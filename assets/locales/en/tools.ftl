## FerroIDE — Stage 12 tools: Database Tools, the HTTP Client, Docker in
## the Services tool window and the Markdown preview.
## Every message here must also exist in pl/tools.ftl (checked by tests).

menu-tools = Tools
category-tools = Tools

## Actions
action-add-data-source = Add Data Source…
action-open-sql-console = Open SQL Console
action-execute-statement = Execute Statement
action-execute-script = Execute Script
action-cancel-statement = Cancel Statement
action-send-http-request = Send HTTP Request
action-show-http-responses = Show HTTP Responses
action-select-http-environment = Select HTTP Environment…
action-toggle-markdown-preview = Toggle Markdown Preview

## Services tool window: Docker
panels-services-docker-connect = Expand to connect to Docker
panels-services-docker-connecting = Connecting to Docker…
panels-services-compose = Compose project
panels-services-containers = Containers ({ $count })
panels-services-images = Images ({ $count })
panels-services-log = Log
panels-services-inspect = Inspect
panels-services-restart = Restart
panels-services-pause = Pause
panels-services-unpause = Unpause
panels-services-remove = Remove

## Database Tools
tools-db-no-sources = No data sources yet. Add PostgreSQL, MySQL, MariaDB, SQLite or SQL Server.
tools-db-edit-source = Edit Data Source…
tools-db-remove-source = Remove Data Source
tools-db-disconnect = Disconnect
tools-db-connect = Connect
tools-db-loading = Loading…
tools-db-empty-node = (empty)
tools-db-set-password-hint = Double-click to enter the password
tools-db-folder-tables = tables
tools-db-folder-views = views
tools-db-folder-columns = columns
tools-db-folder-keys = keys
tools-db-folder-indexes = indexes
tools-db-select-source = Select a data source in the Database tool window first.
tools-db-connected = Connected
tools-db-connecting = Connecting…
tools-db-disconnected = Not connected
tools-db-console-title = Console: { $name }
tools-db-output = Output
tools-db-result-tab = Result { $n }
tools-db-nothing-to-run = Nothing to run: put the caret on a statement or select some SQL.
tools-db-cancelled = Cancelled.
tools-db-log-rows = { $sql } — { $count }{ $more } rows in { $ms } ms
tools-db-log-affected = { $sql } — { $count } rows affected in { $ms } ms
tools-db-log-done = { $sql } — done in { $ms } ms
tools-db-log-error = { $sql } — { $error }
tools-db-rows = { $count } rows
tools-db-rows-more = { $count }+ rows
tools-db-truncated = only the first page (a later statement ran)
tools-db-error = Error: { $error }
tools-db-filter-placeholder = a condition, e.g. id > 10 AND name LIKE 'A%'
tools-db-add-row = Add Row
tools-db-delete-row = Delete Row
tools-db-revert = Revert Changes
tools-db-submit = Submit
tools-db-submitted = { $count } rows changed.
tools-db-submit-failed = Nothing was saved: { $error }
tools-db-set-null = Set NULL
tools-db-copy-value = Copy Value
tools-db-copy-row = Copy Row
tools-db-export = Export Data
tools-db-export-csv = Export to CSV…
tools-db-export-json = Export to JSON…
tools-db-exported = Exported { $count } rows to { $file }.
tools-db-export-failed = Export failed: { $error }
tools-db-field-name = Name
tools-db-field-name-placeholder = e.g. Local PostgreSQL
tools-db-field-kind = Database
tools-db-field-host = Host
tools-db-field-host-placeholder = localhost
tools-db-field-port = Port
tools-db-field-port-placeholder = default
tools-db-field-database = Database
tools-db-field-database-placeholder = the database to connect to
tools-db-field-user = User
tools-db-field-user-placeholder = user name (empty on SQL Server: Windows authentication)
tools-db-field-password = Password
tools-db-field-password-placeholder = asked for when empty
tools-db-field-file = Database file
tools-db-field-file-placeholder = relative to the project, or absolute
tools-db-field-url = Connection URL (optional)
tools-db-field-url-placeholder = postgres://user@host/db — used instead of the fields above
tools-db-field-options = Options
tools-db-field-options-placeholder = e.g. sslmode=require; encrypt=true; trust_server_certificate=true
tools-db-save-password = Remember the password (in the FerroIDE data folder, not in the project)
tools-db-read-only = Read-only: allow only queries
tools-db-browse = Browse…
tools-db-pick-file = Choose the database file
tools-db-test = Test Connection
tools-db-testing = Connecting…
tools-db-test-ok = Connected: { $version }
tools-db-test-failed = Cannot connect: { $error }
tools-db-save = Save
tools-db-file-required = Choose the database file.
tools-db-password-title = Password for { $name }

## HTTP Client
tools-http-responses = HTTP Responses
tools-http-empty = Send a request from an .http or .rest file with its ▶ icon.
tools-http-rerun = Send Again
tools-http-clear = Clear History
tools-http-environment = Environment: { $name }
tools-http-no-environment = (none)
tools-http-sending = Sending { $method } { $url }…
tools-http-saved-to = saved to { $path }
tools-http-tab-body = Body
tools-http-tab-headers = Headers
tools-http-tab-request = Request
tools-http-binary-body = { $size } of binary data ({ $type })
tools-http-unresolved = Sent with unknown variables: { $names }
tools-http-failed = The request could not be sent: { $error }
tools-http-not-http = Put the caret in a request of an .http or .rest file.
tools-http-send-tooltip = Send { $request }

## Markdown
tools-markdown-preview-title = Preview { $file }
tools-markdown-empty = Nothing to show yet.
tools-markdown-not-markdown = The preview is for Markdown files.
