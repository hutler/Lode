# Lode for Unreal: guide

Install Lode in a Blueprint or C++ project, connect the editor to your depot and submit your first asset. The steps and screenshots below use Unreal Engine 5.8.4 on Windows x64 and Lode 0.5.2.

If something goes wrong, see [troubleshooting.md](troubleshooting.md).

## 1. What you need

- Install Unreal Engine 5.8 and open your project once to confirm it works.
- Install the Lode client. For the tested version, download and run `lode-0.5.2-x64.msi` from the [Lode 0.5.2 release](https://github.com/hutler/Lode/releases/tag/lode-v0.5.2). Open a new PowerShell window and run `lode --version`.
- A Lode server you can reach, and a user on it. Ask whoever runs the server for its address (such as `https://lode.example.com`) and for a token, or a name and password.

## 2. Put the project in a Lode workspace

The plugin works on the Lode workspace that holds your `.uproject` file. There are two ways to get one.

**The depot already holds the project.** Check it out:

```
lode login https://lode.example.com
lode checkout https://lode.example.com/game C:\Work\Game
```

**You are adding an existing project to a new depot.** Sign in with an account that can create depots. From the directory containing the `.uproject`, import the project with the Unreal template.

```
cd C:\Work\Game
lode login https://lode.example.com
lode init https://lode.example.com/game --template unreal -m "Import"
```

The template writes two files that every Unreal depot should have:

- `.lodeignore` leaves out `Binaries/`, `Intermediate/`, `Saved/`, `DerivedDataCache/` and other generated folders.
- `.lodeconfig` marks `.uasset` and `.umap` files as needing a lock. Lode keeps those files read-only on disk until you lock them, because binary assets cannot be merged.

From the folder containing your `.uproject`, run `lode whoami` and `lode status`. Check the account, server and branch before opening the editor.

## 3. Install the plugin on Windows

### Get a plugin ZIP for your engine build

For Unreal Engine **5.8.4** from the Epic Games Launcher on Windows x64, download the ready-built plugin and continue with **Install in your project** below. [Download Lode 0.1.0 for UE 5.8.4 (Win64 ZIP)](https://github.com/hutler/Lode/releases/download/unreal-v0.1.0/LodeSourceControl-UE5.8.4-Win64.zip).

For a different UE 5.8 build, use a ZIP built with your team's engine installation or build one on a Windows machine with Git, UE 5.8 and the Visual Studio C++ toolchain. The verified build used Visual Studio 2022 Build Tools, MSVC 14.44 and the Windows SDK 10.0.26100.0. [Epic's Visual Studio setup guide](https://dev.epicgames.com/documentation/en-us/unreal-engine/setting-up-visual-studio-development-environment-for-cplusplus-projects-in-unreal-engine?application_version=5.8).

In PowerShell, start in a directory **outside** your game project. Set `$engine` to the installation folder that contains the `Engine` directory.

```powershell
git clone --branch unreal-v0.1.0 --depth 1 https://github.com/hutler/Lode.git
Set-Location .\Lode
$engine = 'C:\Program Files\Epic Games\UE_5.8'
.\unreal\Scripts\BuildPlugin.ps1 -Engine $engine
```

Wait for `Built ...LodeSourceControl-UE5.8-Win64.zip`. The archive is in `unreal\Build`. Teammates can install this ZIP directly, including in Blueprint-only projects.

### Install in your project

1. Close the editor. Locate your `.uproject` in File Explorer. Create a folder named `Plugins` next to it if needed.
2. Extract the ZIP to a temporary directory. Find the **`LodeSourceControl-UE5.8` folder containing `LodeSourceControl.uplugin`**. Copy that entire folder into `Plugins` and rename the copy to **`LodeSourceControl`**.
3. Check the layout before you open the project. Both the descriptor and the compiled editor DLL should be present.

```text
Game/
├── Game.uproject
└── Plugins/
    └── LodeSourceControl/
        ├── LodeSourceControl.uplugin
        └── Binaries/Win64/UnrealEditor-LodeSourceControl.dll
```

4. Open the `.uproject` in the same engine build. Go to **Edit > Plugins > Installed > Source Control**. The box next to **Lode** should be checked. If it is unchecked, enable it and restart the editor when prompted.

![Plugins window with Installed > Source Control selected and Lode enabled](images/installed-plugin.png)

If the editor reports a missing or incompatible module, close it, build the ZIP with that project's exact engine installation and replace the old plugin folder with the newly built copy.

## 4. Connect

1. Open **Revision Control** at the bottom right of the editor and select **Connect to Revision Control…**. If the project already uses a provider, choose **Change Revision Control Settings…**.

   ![Revision Control menu with Connect to Revision Control](images/revision-control-menu.jpg)

2. Choose **Lode** in the **Provider** dropdown. Leave **Path to lode** empty if the editor finds the client. Otherwise paste the full path to `lode.exe` (in PowerShell, `(Get-Command lode).Source`).
3. Lode uses the CLI sign-in from step 2. Compare the workspace path, server, depot, branch and user with your project. The screenshot shows the sample depot and user from the installation check.

   ![Revision Control Login with Lode selected, the sample workspace and the Accept Settings button](images/lode-settings.jpg)

4. Click **Accept Settings**. Hover over **Revision Control**. A green check and a tooltip with the Lode version, user and revision confirm the editor connected.

   ![Connected Lode tooltip showing depot sample, branch main at r2 and user alice](images/connected-workspace.jpg)

**Try a first submit.** In a test depot, create a Material in the Content Browser and save it. Right-click it and choose **Revision Control > Mark For Add** if it is untracked. Right-click the material again, choose **Revision Control > Check In**, enter a description and submit. Run `lode log -n 1 -v` from the project directory to confirm the new revision, description and asset path.

## 5. Daily work

**See who has what.** Asset icons in the Content Browser show their state: locked by you, locked by someone else (hover to see who), needs a lock, newer on the server, added, modified, conflicted. The plugin asks the server for locks and newer versions about once a minute for the assets you are looking at; change that in the settings.

**Edit an asset.** Open it and change it. Because the file is read-only, the editor offers to **Check Out**. Checking out takes the Lode lock; no one else can then lock the asset until you submit or revert. If someone else holds the lock, the editor tells you who.

Text files such as `.ini` files need no lock: edit them and they show as modified.

**Get the latest.** **Revision Control > Sync Content** runs `lode update`. Assets that changed on the server are reloaded. If an asset changed both here and on the server, it becomes conflicted: right-click it in the Content Browser and choose **Keep My Version** or **Take Their Version** in the "Lode conflict" section. Text files that conflict get the usual conflict markers; fix the file, then mark it resolved.

**Submit.** **Revision Control > Submit Content** (or **View Changes**, then **Submit**). Write a description and submit. Your locks are released unless you tick **Keep Files Checked Out** (or set "Keep locks after submit" in the settings).

**Revert.** Right-click > **Revision Control > Revert** throws away your change and releases the lock.

**History and diff.** Right-click > **Revision Control > History** lists every submit of the asset, following renames. Select a revision and choose **Diff Against Previous** or **Diff Against Workspace**: the plugin fetches that version and the editor's own asset diff compares them.

**Rename and move.** Rename or move assets in the Content Browser as usual. The plugin records the move so history follows the asset, and adds the redirector the editor leaves behind. Submit the redirector together with the asset; fix up redirectors later as you normally would.

## 6. Changelists and shelves

**View Changes** (Tools > View Changes) lists your changes by changelist. Create changelists, drag files between them, and submit one changelist alone.

**Shelve** a changelist to put its changes on the server without submitting them, for review or to pass work to someone else. Shelving from the default changelist first moves the files into a new changelist named after the description. Shelving the same changelist again updates its shelf.

**Tools > Lode Shelves** lists everyone's open shelves. Select one to see its files, then **Unshelve Into My Workspace** to bring its changes into your workspace.

## 7. Settings

**Edit > Editor Preferences** is not used; all settings are in the Revision Control dialog:

| Setting | What it does |
| --- | --- |
| Path to lode | The `lode` program. Empty means the one on `PATH`, then the usual install folders |
| Refresh locks every (seconds) | How often the server is asked about locks and newer versions (10 to 3600; default 60) |
| Keep locks after submit | Keep your locks on submitted assets by default |

The settings are saved per project in `Saved/Config/<Platform>/SourceControlSettings.ini`, and never contain a token or password.

## 8. For plugin developers

- To build the Windows ZIP, follow section 3. For the test commands below, start in the repository's `unreal` directory.
- Run the tests: `Scripts/RunTests.ps1 -Engine ...` runs every `Lode.*` automation test against a fake `lode` (`LodeSourceControl/Tests/FakeLode/fake_lode.py`, run with the engine's own Python).
- End-to-end tests: `Scripts/RunTests.ps1 -Engine ... -E2E -Lode C:\path\lode.exe -Loded C:\path\loded.exe -Repeat 3` starts a real server with two users each time and runs `Lode.E2E`.
- After a Lode release, refresh the fake's recorded answers with `Tests/FakeLode/record_scenarios.py --lode ... --loded ...` and run the tests again.
