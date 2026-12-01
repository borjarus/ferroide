## FerroIDE — narzędzia etapu 12: Database Tools, klient HTTP, Docker w
## oknie Services i podgląd Markdown.
## Każdy komunikat musi istnieć także w en/tools.ftl (sprawdzają to testy).

menu-tools = Narzędzia
category-tools = Narzędzia

## Akcje
action-add-data-source = Dodaj źródło danych…
action-open-sql-console = Otwórz konsolę SQL
action-execute-statement = Wykonaj instrukcję
action-execute-script = Wykonaj skrypt
action-cancel-statement = Przerwij instrukcję
action-send-http-request = Wyślij żądanie HTTP
action-show-http-responses = Pokaż odpowiedzi HTTP
action-select-http-environment = Wybierz środowisko HTTP…
action-toggle-markdown-preview = Przełącz podgląd Markdown

## Okno Services: Docker
panels-services-docker-connect = Rozwiń, aby połączyć z Dockerem
panels-services-docker-connecting = Łączenie z Dockerem…
panels-services-compose = projekt Compose
panels-services-containers = Kontenery ({ $count })
panels-services-images = Obrazy ({ $count })
panels-services-log = Log
panels-services-inspect = Szczegóły
panels-services-restart = Uruchom ponownie
panels-services-pause = Wstrzymaj
panels-services-unpause = Wznów
panels-services-remove = Usuń

## Database Tools
tools-db-no-sources = Brak źródeł danych. Dodaj PostgreSQL, MySQL, MariaDB, SQLite lub SQL Server.
tools-db-edit-source = Edytuj źródło danych…
tools-db-remove-source = Usuń źródło danych
tools-db-disconnect = Rozłącz
tools-db-connect = Połącz
tools-db-loading = Wczytywanie…
tools-db-empty-node = (pusto)
tools-db-set-password-hint = Kliknij dwukrotnie, aby podać hasło
tools-db-folder-tables = tabele
tools-db-folder-views = widoki
tools-db-folder-columns = kolumny
tools-db-folder-keys = klucze
tools-db-folder-indexes = indeksy
tools-db-select-source = Najpierw wybierz źródło danych w oknie Database.
tools-db-connected = Połączono
tools-db-connecting = Łączenie…
tools-db-disconnected = Nie połączono
tools-db-console-title = Konsola: { $name }
tools-db-output = Wyjście
tools-db-result-tab = Wynik { $n }
tools-db-nothing-to-run = Nie ma czego wykonać: ustaw kursor w instrukcji albo zaznacz fragment SQL.
tools-db-cancelled = Przerwano.
tools-db-log-rows = { $sql } — wierszy: { $count }{ $more } w { $ms } ms
tools-db-log-affected = { $sql } — zmienionych wierszy: { $count } w { $ms } ms
tools-db-log-done = { $sql } — wykonano w { $ms } ms
tools-db-log-error = { $sql } — { $error }
tools-db-rows = wierszy: { $count }
tools-db-rows-more = wierszy: { $count }+
tools-db-truncated = tylko pierwsza strona (wykonano kolejną instrukcję)
tools-db-error = Błąd: { $error }
tools-db-filter-placeholder = warunek, np. id > 10 AND name LIKE 'A%'
tools-db-add-row = Dodaj wiersz
tools-db-delete-row = Usuń wiersz
tools-db-revert = Cofnij zmiany
tools-db-submit = Zatwierdź
tools-db-submitted = Zmieniono wierszy: { $count }.
tools-db-submit-failed = Nic nie zapisano: { $error }
tools-db-set-null = Ustaw NULL
tools-db-copy-value = Kopiuj wartość
tools-db-copy-row = Kopiuj wiersz
tools-db-export = Eksportuj dane
tools-db-export-csv = Eksportuj do CSV…
tools-db-export-json = Eksportuj do JSON…
tools-db-exported = Wyeksportowano wierszy: { $count } do { $file }.
tools-db-export-failed = Eksport nie powiódł się: { $error }
tools-db-field-name = Nazwa
tools-db-field-name-placeholder = np. Lokalny PostgreSQL
tools-db-field-kind = Baza danych
tools-db-field-host = Host
tools-db-field-host-placeholder = localhost
tools-db-field-port = Port
tools-db-field-port-placeholder = domyślny
tools-db-field-database = Baza
tools-db-field-database-placeholder = baza, z którą się połączyć
tools-db-field-user = Użytkownik
tools-db-field-user-placeholder = nazwa użytkownika (pusta w SQL Server: uwierzytelnianie Windows)
tools-db-field-password = Hasło
tools-db-field-password-placeholder = zapytam, gdy puste
tools-db-field-file = Plik bazy
tools-db-field-file-placeholder = względem projektu albo bezwzględnie
tools-db-field-url = URL połączenia (opcjonalnie)
tools-db-field-url-placeholder = postgres://user@host/db — zamiast pól powyżej
tools-db-field-options = Opcje
tools-db-field-options-placeholder = np. sslmode=require; encrypt=true; trust_server_certificate=true
tools-db-save-password = Zapamiętaj hasło (w katalogu danych FerroIDE, nie w projekcie)
tools-db-read-only = Tylko do odczytu: pozwól wyłącznie na zapytania
tools-db-browse = Przeglądaj…
tools-db-pick-file = Wybierz plik bazy
tools-db-test = Testuj połączenie
tools-db-testing = Łączenie…
tools-db-test-ok = Połączono: { $version }
tools-db-test-failed = Nie można połączyć: { $error }
tools-db-save = Zapisz
tools-db-file-required = Wybierz plik bazy.
tools-db-password-title = Hasło do { $name }

## Klient HTTP
tools-http-responses = Odpowiedzi HTTP
tools-http-empty = Wyślij żądanie z pliku .http lub .rest ikoną ▶.
tools-http-rerun = Wyślij ponownie
tools-http-clear = Wyczyść historię
tools-http-environment = Środowisko: { $name }
tools-http-no-environment = (brak)
tools-http-sending = Wysyłanie { $method } { $url }…
tools-http-saved-to = zapisano w { $path }
tools-http-tab-body = Treść
tools-http-tab-headers = Nagłówki
tools-http-tab-request = Żądanie
tools-http-binary-body = { $size } danych binarnych ({ $type })
tools-http-unresolved = Wysłano z nieznanymi zmiennymi: { $names }
tools-http-failed = Nie udało się wysłać żądania: { $error }
tools-http-not-http = Ustaw kursor w żądaniu pliku .http lub .rest.
tools-http-send-tooltip = Wyślij { $request }

## Markdown
tools-markdown-preview-title = Podgląd { $file }
tools-markdown-empty = Na razie nic do pokazania.
tools-markdown-not-markdown = Podgląd jest dla plików Markdown.
