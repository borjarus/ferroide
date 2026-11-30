# Stage 11: extensions.

action-toggle-extensions = Extensions
action-show-extensions = Extensions…
action-install-extension-from-file = Install Extension from File…
action-install-extension-from-folder = Install Extension from Folder…
action-check-extension-updates = Check for Extension Updates
action-reload-extensions = Reload Extensions
menu-extensions = Extensions
tool-extensions = Extensions
settings-page-extensions = Extensions

extension-tab-installed = Installed
extension-tab-registry = Registry
extension-origin-builtin = Built-in
extension-origin-installed = Installed
extension-origin-dev = Development
extension-enabled = Enabled
extension-approve = Approve
extension-revoke = Revoke
extension-uninstall = Uninstall
extension-reset = Enable Again
extension-install = Install
extension-update = Update
extension-installed-label = Installed
extension-unsigned = unsigned
extension-changes-note = Changes apply at once. Language servers of a newly enabled language start in projects opened afterwards.

extension-permissions-builtin = Trusted (built in):
extension-permissions-needed = Needs your approval:
extension-permissions-approved = Approved:
extension-permissions-none = Needs no permissions.
extension-permissions-install = Installing approves: { $permissions }
extension-permission-read = read the project’s files
extension-permission-write = read and write the project’s files
extension-permission-process = run { $program }
extension-permission-process-any = run any program
extension-permission-network = download from { $host }
extension-permission-network-any = download from any host

extension-count-languages = { $count ->
    [one] 1 language
   *[other] { $count } languages
}
extension-count-themes = { $count ->
    [one] 1 theme file
   *[other] { $count } theme files
}
extension-count-snippets = { $count ->
    [one] 1 snippet file
   *[other] { $count } snippet files
}
extension-count-run-templates = { $count ->
    [one] 1 run template
   *[other] { $count } run templates
}
extension-count-actions = { $count ->
    [one] 1 action
   *[other] { $count } actions
}
extension-count-panels = { $count ->
    [one] 1 panel
   *[other] { $count } panels
}
extension-count-servers = { $count ->
    [one] 1 language server
   *[other] { $count } language servers
}
extension-count-adapters = { $count ->
    [one] 1 debug adapter
   *[other] { $count } debug adapters
}

extension-fault-disabled = Stopped after repeated failures: { $reason }
extension-last-error = Last failure: { $error }
extension-call-failed = { $extension }: { $error }
extension-no-editor = Open a file to use this action.
extension-install-prompt = Install
extension-installed = { $name } installed.
extension-installed-needs-approval = { $name } installed. Approve its permissions in Settings → Extensions.
extension-install-failed = Could not install the extension: { $error }
extension-no-registry = No extension registry is set ([extensions] registry in settings.toml).
extension-registry-loading = Loading the registry…
extension-registry-empty = The registry lists no extensions for this FerroIDE.
extension-up-to-date = Extensions are up to date.
extension-updates-done = Updated: { $installed }. Waiting: { $waiting }
extension-update-failed = Could not check for extension updates: { $error }

extension-panels-empty = No extension panels
extension-panels-empty-detail = Extensions can add panels here; see Settings → Extensions.
extension-panel-loading = Loading…
extension-panel-failed = The extension could not fill this panel.
extension-panel-no-rows = Nothing to show.
