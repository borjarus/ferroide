# Etap 11: rozszerzenia.

action-toggle-extensions = Rozszerzenia
action-show-extensions = Rozszerzenia…
action-install-extension-from-file = Zainstaluj rozszerzenie z pliku…
action-install-extension-from-folder = Zainstaluj rozszerzenie z folderu…
action-check-extension-updates = Sprawdź aktualizacje rozszerzeń
action-reload-extensions = Przeładuj rozszerzenia
menu-extensions = Rozszerzenia
tool-extensions = Rozszerzenia
settings-page-extensions = Rozszerzenia

extension-tab-installed = Zainstalowane
extension-tab-registry = Rejestr
extension-origin-builtin = Wbudowane
extension-origin-installed = Zainstalowane
extension-origin-dev = Deweloperskie
extension-enabled = Włączone
extension-approve = Zatwierdź
extension-revoke = Cofnij zgodę
extension-uninstall = Odinstaluj
extension-reset = Włącz ponownie
extension-install = Zainstaluj
extension-update = Aktualizuj
extension-installed-label = Zainstalowane
extension-unsigned = niepodpisane
extension-changes-note = Zmiany działają od razu. Serwery języka nowo włączonego języka startują w projektach otwartych później.

extension-permissions-builtin = Zaufane (wbudowane):
extension-permissions-needed = Wymaga Twojej zgody:
extension-permissions-approved = Zatwierdzone:
extension-permissions-none = Nie potrzebuje uprawnień.
extension-permissions-install = Instalacja zatwierdza: { $permissions }
extension-permission-read = odczyt plików projektu
extension-permission-write = odczyt i zapis plików projektu
extension-permission-process = uruchamianie { $program }
extension-permission-process-any = uruchamianie dowolnych programów
extension-permission-network = pobieranie z { $host }
extension-permission-network-any = pobieranie z dowolnego hosta

extension-count-languages = { $count ->
    [one] 1 język
    [few] { $count } języki
   *[other] { $count } języków
}
extension-count-themes = { $count ->
    [one] 1 plik motywów
    [few] { $count } pliki motywów
   *[other] { $count } plików motywów
}
extension-count-snippets = { $count ->
    [one] 1 plik fragmentów kodu
    [few] { $count } pliki fragmentów kodu
   *[other] { $count } plików fragmentów kodu
}
extension-count-run-templates = { $count ->
    [one] 1 szablon uruchomienia
    [few] { $count } szablony uruchomienia
   *[other] { $count } szablonów uruchomienia
}
extension-count-actions = { $count ->
    [one] 1 akcja
    [few] { $count } akcje
   *[other] { $count } akcji
}
extension-count-panels = { $count ->
    [one] 1 panel
    [few] { $count } panele
   *[other] { $count } paneli
}
extension-count-servers = { $count ->
    [one] 1 serwer języka
    [few] { $count } serwery języka
   *[other] { $count } serwerów języka
}
extension-count-adapters = { $count ->
    [one] 1 adapter debugera
    [few] { $count } adaptery debugera
   *[other] { $count } adapterów debugera
}

extension-fault-disabled = Zatrzymane po powtarzających się awariach: { $reason }
extension-last-error = Ostatnia awaria: { $error }
extension-call-failed = { $extension }: { $error }
extension-no-editor = Otwórz plik, aby użyć tej akcji.
extension-install-prompt = Zainstaluj
extension-installed = Zainstalowano { $name }.
extension-installed-needs-approval = Zainstalowano { $name }. Zatwierdź jego uprawnienia w Ustawienia → Rozszerzenia.
extension-install-failed = Nie udało się zainstalować rozszerzenia: { $error }
extension-no-registry = Nie ustawiono rejestru rozszerzeń ([extensions] registry w settings.toml).
extension-registry-loading = Wczytywanie rejestru…
extension-registry-empty = Rejestr nie zawiera rozszerzeń dla tej wersji FerroIDE.
extension-up-to-date = Rozszerzenia są aktualne.
extension-updates-done = Zaktualizowano: { $installed }. Oczekuje: { $waiting }
extension-update-failed = Nie udało się sprawdzić aktualizacji rozszerzeń: { $error }

extension-panels-empty = Brak paneli rozszerzeń
extension-panels-empty-detail = Rozszerzenia mogą dodawać tu panele; zobacz Ustawienia → Rozszerzenia.
extension-panel-loading = Wczytywanie…
extension-panel-failed = Rozszerzenie nie mogło wypełnić tego panelu.
extension-panel-no-rows = Nic do pokazania.
