# ADR-006: Remote development — `ferro-server` over SSH

- **Status:** Proposed (Stage 12 preparation, P2; not implemented)
- **Date:** 2026-11-30
- **Stage:** 12

## Context

Developers increasingly keep their code, toolchains, databases and
containers on another machine: a workstation under the desk, a cloud VM, a
dev container. JetBrains Gateway, VS Code Remote-SSH and Zed's remote
projects all split the IDE in two: the UI stays local, everything that
touches the project runs remotely. The plan (§8, Stage 12) asks for the
architecture of `ferro-server`, run over SSH, as preparation; building it
is a later stage.

FerroIDE is already shaped for this split:

- every view depends on the service traits of `ferro_services`
  (`ProjectService`, `LanguageService`, `SearchService`, `VcsService`,
  `RunService`, `DebugService`, `TerminalService`, and in Stage 12
  `DatabaseService`, `HttpService`, `DockerService`), never on their
  implementations (plan §5.3);
- those traits are executor-agnostic: requests are boxed `Send` futures,
  notifications arrive over `async_channel` receivers (ADR-002);
- the implementations (`FsProjectService`, `LspLanguageService`,
  `GitVcsService`, `TaskRunService`, `DapDebugService`,
  `PtyTerminalService`, `DbToolsService`, …) live in GUI-free crates.

## Decision

1. **Two processes, one protocol.** The local FerroIDE keeps the UI, the
   editor buffers, settings, keymaps, themes and extensions' UI
   contributions. `ferro-server`, a headless binary built from the same
   workspace, runs on the remote machine and hosts the service
   implementations against the remote file system, toolchains, Git,
   language servers, debug adapters, shells, databases and Docker.

2. **The service traits are the protocol.** A code generator (or a
   `#[remote]` attribute macro on the traits in `ferro_services`) produces,
   for each trait, a *proxy* implementing it locally and a *dispatcher*
   calling the real implementation remotely. A call is a request
   `{id, service, method, args}`; its future resolves with the response
   `{id, result}`; a subscription becomes a stream of notifications
   `{subscription, event}`. Views do not change: the window gets proxies
   instead of local services, exactly as `--demo` gets mocks.

3. **Transport: SSH, then a multiplexed byte stream.** FerroIDE starts
   `ssh <host> ferro-server --stdio` with the user's OpenSSH (keys, agent,
   `~/.ssh/config`, jump hosts, `ControlMaster` all work unchanged; no SSH
   library in the IDE, as Git already relies on the system's `git`).
   Messages are length-prefixed MessagePack frames (`rmp-serde`) on that
   stdio pair, multiplexed by request and subscription id. Cancellation is a
   `cancel {id}` frame; dropping a proxy future sends it (ADR-002 §4).

4. **Installing the server.** On first connection FerroIDE probes
   `~/.ferroide-server/<version>/ferro-server --version`; when missing it
   uploads the matching build (the release ships Linux x86-64 and AArch64
   servers; macOS and Windows servers come later) over the same SSH
   connection (`cat > …` then `chmod +x`) and verifies its SHA-256. Server
   and client versions must match exactly; a mismatch reinstalls.

5. **What stays local.**
   - Editing: keystrokes never cross the network. The buffer is local; the
     server receives saves and, for language servers, `didChange` deltas
     (the LSP client runs on the server, next to the server processes).
   - Rendering, themes, keymaps, settings (user-level), extension *data*.
   - The HTTP Client: requests go out from where the user sits, unless a
     request names `@remote` (later).
   - Project settings (`.ferroide/`) are files of the project, so they are
     read remotely.

6. **What runs remotely.** File system and watcher, the persistent index
   and Find in Files (search results stream back), Git, run configurations
   and tests, terminals (PTY bytes stream both ways), language servers and
   debug adapters, Database Tools (the database is usually reachable only
   from there) and Docker (the remote daemon).

7. **Latency budget.** Every interaction that needs the server shows its
   result progressively or optimistically: Quick Open queries the remote
   index but keeps a local cache of the file list; completion keeps the
   local word/keyword items while the server answers; saving is
   acknowledged locally and confirmed asynchronously. Target: Quick Open
   and Go to Definition under 150 ms on a 50 ms round trip.

8. **Failure.** A dropped connection keeps the window open in a
   read-only "Reconnecting…" state (unsaved buffers stay editable and are
   saved on reconnect, with a conflict check against the remote stamp).
   The server survives the connection for 10 minutes (terminals and runs
   keep going) and the client re-attaches by a session token.

9. **Security.** The server listens on nothing; all traffic is inside the
   SSH session. It runs with the user's own permissions. Extensions'
   WebAssembly components run where their capabilities point (file system
   and process permissions on the server, UI-free data locally), with the
   same approval model as ADR-005.

## Consequences

- New crates when implemented: `ferro_remote` (framing, multiplexing, the
  proxy/dispatcher machinery and the generated code), the `ferro-server`
  binary, and a "Connect to Host…" welcome-screen action with a host list
  (from `~/.ssh/config`) and the server install flow.
- Service traits must stay serializable: arguments and results use plain
  data (paths, strings, the `ferro_services` structs, which then derive
  `Serialize`/`Deserialize`). Closures or trait objects in signatures are
  not allowed — a rule to keep from now on.
- Paths are remote paths; the window shows `host:path` in the title and
  recent projects remember the host.
- Testing: the same service test suites run against an in-process
  `ferro-server` over an in-memory pipe, plus an SSH test to `localhost`
  in CI.
- Stage 12's tools already fit: Database Tools, the HTTP Client and Docker
  are services behind traits, created lazily, so on a remote project they
  would run on the server with no view changes.

## Alternatives considered

- **Remote file system only (SSHFS / SFTP), everything else local.**
  Simple, but language servers, builds and Git over a network file system
  are slow and wrong (toolchains and paths differ); rejected.
- **A web UI served by the remote machine.** Gives up GPUI and the native
  performance the plan is built on; rejected.
- **libssh2 / russh inside the IDE.** Would duplicate the user's SSH
  configuration and agent handling that OpenSSH already gets right; kept as
  a fallback for platforms without OpenSSH.
- **JSON-RPC like LSP.** Readable, but slower and larger for file and
  search payloads; MessagePack keeps the same structure with binary data.
