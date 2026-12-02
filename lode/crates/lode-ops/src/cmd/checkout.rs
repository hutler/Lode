//! `lode checkout <server-url>/<depot> [dir]`.

use std::path::PathBuf;

use futures::TryStreamExt;
use lode_client::{Client, ServerUrl};
use lode_proto::read::ManifestEntry;
use lode_workspace::db::keys;
use lode_workspace::{ViewSpec, Workspace, WorkspaceInit};
use serde_json::{json, Value};

use crate::context::Ctx;
use crate::error::{OpError, OpResult};
use crate::materialize::fetch_entries;
use crate::output::human_bytes;

/// Config key: revision a checkout is filling in; removed when it is complete.
pub const CHECKOUT_REV: &str = "checkout_rev";

/// `lode checkout` options.
#[derive(Debug, clap::Args)]
pub struct CheckoutArgs {
    /// `<server-url>/<depot>`, or a depot name with --server or LODE_SERVER.
    pub target: String,
    /// Directory to create (default: the depot name).
    pub dir: Option<PathBuf>,
    /// Branch to check out.
    #[arg(long, short = 'b', default_value = "main")]
    pub branch: String,
    /// Only paths matching this glob (repeatable).
    #[arg(long)]
    pub include: Vec<String>,
    /// Leave out paths matching this glob (repeatable).
    #[arg(long)]
    pub exclude: Vec<String>,
}

/// The options `lode checkout` gets when only the target is given.
impl Default for CheckoutArgs {
    fn default() -> Self {
        Self {
            target: String::new(),
            dir: None,
            branch: "main".into(),
            include: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

/// Splits `https://host/prefix/depot` into the server and the depot.
pub(crate) fn split_target(ctx: &Ctx, target: &str) -> OpResult<(ServerUrl, String)> {
    if target.contains("://") {
        let trimmed = target.trim_end_matches('/');
        let (server, depot) = trimmed
            .rsplit_once('/')
            .filter(|(s, d)| !d.is_empty() && s.contains("://") && !s.ends_with('/'))
            .ok_or_else(|| {
                OpError::usage(format!("`{target}` has no depot: use <server-url>/<depot>"))
            })?;
        if server.ends_with(':') || server.ends_with("://") {
            return Err(OpError::usage(format!(
                "`{target}` has no depot: use <server-url>/<depot>"
            )));
        }
        Ok((ctx.parse_server(server)?, depot.to_owned()))
    } else {
        Ok((ctx.server_url(None)?, target.to_owned()))
    }
}

/// The client drops one trailing slash before appending its API path to a parsed URL.
fn server_base(url: &ServerUrl) -> &str {
    url.as_str().strip_suffix('/').unwrap_or(url.as_str())
}

/// Fetches the full manifest at `rev` for `view` and returns it with the access epoch.
pub async fn full_manifest(
    client: &Client,
    depot: &str,
    rev: u64,
    view: &ViewSpec,
) -> OpResult<(Vec<ManifestEntry>, Option<u64>)> {
    let stream = client
        .manifest(depot, rev, &view.include, &view.exclude)
        .await?;
    let epoch = stream.access_epoch();
    let entries: Vec<ManifestEntry> = stream.try_collect().await?;
    Ok((entries, epoch))
}

/// Creates (or resumes) a workspace and fills it.
pub async fn checkout(ctx: &Ctx, args: CheckoutArgs) -> OpResult<Value> {
    let (server, depot) = split_target(ctx, &args.target)?;
    let dir = ctx.local(args.dir.as_deref().unwrap_or(std::path::Path::new(&depot)));
    let view = ViewSpec {
        include: args.include.clone(),
        exclude: args.exclude.clone(),
    };
    view.compile()?;

    let init = WorkspaceInit {
        server_url: server.to_string(),
        depot: depot.clone(),
        branch: args.branch.clone(),
        view: view.clone(),
    };
    let dot_lode = dir.join(lode_workspace::layout::DOT_LODE);
    let resuming = dot_lode.join(lode_workspace::layout::DB_FILE).is_file();
    let (mut ws, _lock, client) = if resuming {
        let mut ws = Workspace::open(&lode_workspace::paths::canonical(&dir)?)?;
        let lock = ws.lock()?;
        let db = ws.db();
        if db.config(keys::SYNCED_REV)?.is_some() {
            return Err(OpError::failed(
                "already_a_workspace",
                format!(
                    "{} is already a workspace; use `lode update` there",
                    dir.display()
                ),
            ));
        }
        match (
            db.config(keys::SERVER_URL)?,
            db.config(keys::DEPOT)?,
            db.config(keys::BRANCH)?,
        ) {
            // Creation stopped before the transaction that binds the workspace to its target.
            (None, None, None) => ws.initialize(&init)?,
            (Some(url), Some(name), Some(branch))
                if name == depot
                    && branch == args.branch
                    && ctx
                        .parse_server(&url)
                        .is_ok_and(|saved| server_base(&saved) == server_base(&server)) => {}
            _ => {
                return Err(OpError::failed(
                    "already_a_workspace",
                    format!(
                        "Resume checkout in {} with its original server, depot and branch.",
                        dir.display()
                    ),
                ))
            }
        }
        (ws, lock, ctx.client(&server)?)
    } else {
        let client = ctx.client(&server)?;
        // Only a `.lode` left by a checkout stopped before its database existed may be here.
        if dir.exists()
            && std::fs::read_dir(&dir)?
                .filter_map(Result::ok)
                .any(|e| e.file_name() != lode_workspace::layout::DOT_LODE)
        {
            return Err(OpError::failed(
                "not_empty",
                format!("{} exists and is not empty", dir.display()),
            ));
        }
        // Ask the server first, so a wrong depot or branch leaves nothing behind.
        let head = client.branch(&depot, &args.branch).await?.head_rev;
        let mut ws = Workspace::create(&dir, &init)?;
        let lock = ws.lock()?;
        crate::crash::point("checkout.created");
        ws.db_mut()
            .write(|tx| tx.set_config(CHECKOUT_REV, &head.to_string()))?;
        (ws, lock, client)
    };

    let rev = match ws.db().config_u64(CHECKOUT_REV)? {
        Some(r) => r,
        None => {
            let head = client.branch(&depot, &args.branch).await?.head_rev;
            ws.db_mut()
                .write(|tx| tx.set_config(CHECKOUT_REV, &head.to_string()))?;
            head
        }
    };
    let view = ws.view_spec()?;
    let (entries, epoch) = full_manifest(&client, &depot, rev, &view).await?;
    let count = entries.len();
    crate::crash::point("checkout.planned");
    let fetched = fetch_entries(&mut ws, &client, &depot, entries, ctx).await?;
    crate::crash::point("checkout.fetched");
    ws.db_mut().write(|tx| {
        tx.set_config(keys::SYNCED_REV, &rev.to_string())?;
        if let Some(e) = epoch {
            tx.set_config(keys::ACCESS_EPOCH, &e.to_string())?;
        }
        tx.remove_config(CHECKOUT_REV)
    })?;
    crate::cmd::locks::protect_all(&ws)?;
    let root = ws.root().to_path_buf();
    ctx.out.line(format!(
        "Checked out {depot}@{} r{rev} into {}: {count} files ({}).",
        args.branch,
        root.display(),
        human_bytes(fetched.bytes)
    ));
    Ok(json!({
        "workspace": root,
        "server": server.as_str(),
        "depot": depot,
        "branch": args.branch,
        "rev": rev,
        "files": count,
        "fetched": fetched.files,
        "downloaded": fetched.downloaded,
        "bytes_downloaded": fetched.bytes_downloaded,
        "bytes_reused": fetched.bytes_reused,
        "obliterated": fetched.obliterated,
        "resumed": resuming,
    }))
}
