# Lode for Unreal

An Unreal Editor plugin that makes Lode a revision control provider, so artists and designers can lock, sync, submit and shelve from inside the editor. The Win64 plugin has been built and installed in a Blueprint-only project with Unreal Engine 5.8.4.

- [Download Lode 0.1.0 for UE 5.8.4 on Windows x64](https://github.com/hutler/Lode/releases/download/unreal-v0.1.0/LodeSourceControl-UE5.8.4-Win64.zip).
- [Illustrated installation and daily-use guide](docs/guide.md). Install the ZIP in your project and check the connection in the editor. The ZIP also includes this guide as `README.md`.
- [docs/troubleshooting.md](docs/troubleshooting.md): messages and what to do.
- [docs/SPEC.md](docs/SPEC.md): how the plugin works, and what it needs from `lode` (section 5).
- [docs/TASKS.md](docs/TASKS.md): task status.

Layout:

- `LodeSourceControl/`: the plugin (one editor module, `Source/LodeSourceControl/Private`). Every `lode` call goes through `LodeRunner` on a worker thread with `--json`; the JSON fields read are listed in `LodeJsonFields.h`.
- `LodeSourceControl/Tests/FakeLode/`: a fake `lode` for the automation tests, with answers recorded from a real server.
- `LodeSourceControl/Tests/E2E/`: starts a real Lode server for the end-to-end tests.
- `Scripts/`: `BuildPlugin` (zip per engine version) and `RunTests` (automation tests, optionally end-to-end).
