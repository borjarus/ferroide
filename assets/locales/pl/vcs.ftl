## FerroIDE — Kontrola wersji: Commit, historia Git, porównywanie i scalanie.
## Każdy komunikat musi istnieć także w en/vcs.ftl (sprawdzane testem).

## Wspólne
vcs-refresh = Odśwież
vcs-retry = Spróbuj ponownie
vcs-show-diff = Pokaż różnice
vcs-file-count = { $count ->
    [one] { $count } plik
    [few] { $count } pliki
   *[other] { $count } plików
}
vcs-time-now = przed chwilą
vcs-time-minutes = { $n } min temu
vcs-time-hours = { $n } godz. temu
vcs-time-days = { $n ->
    [one] { $n } dzień temu
   *[other] { $n } dni temu
}
vcs-kind-modified = zmieniony
vcs-kind-added = dodany
vcs-kind-deleted = usunięty
vcs-kind-renamed = przemianowany
vcs-kind-untracked = niewersjonowany
vcs-kind-conflicted = konflikt scalania

## Okno Commit
vcs-changes = Zmiany
vcs-loading-changes = Odczytywanie zmian…
vcs-changes-failed = Nie udało się odczytać zmian
vcs-no-changes = Brak zmian
vcs-rollback = Wycofaj
vcs-rollback-not-available = Wycofywanie nie jest dostępne na danych testowych.
vcs-expand-all = Rozwiń wszystko
vcs-collapse-all = Zwiń wszystko
vcs-amend = Popraw ostatni commit
vcs-amend-not-available = Poprawianie commitu nie jest dostępne na danych testowych; powstanie nowy commit.
vcs-selected-count = { $count ->
    [one] wybrano { $count } plik
    [few] wybrano { $count } pliki
   *[other] wybrano { $count } plików
}
vcs-commit-message = Opis commitu
vcs-commit-message-placeholder = Opis commitu
vcs-commit = Zatwierdź
vcs-committed = Zatwierdzono { $count ->
    [one] { $count } plik
    [few] { $count } pliki
   *[other] { $count } plików
} jako { $hash }

## Historia Git
vcs-log = Historia Git
vcs-log-filter-placeholder = Filtruj po tekście, autorze lub skrócie
vcs-log-branch-filter = Filtruj po gałęzi
vcs-log-all-branches = Wszystkie gałęzie
vcs-log-loading = Odczytywanie historii…
vcs-log-failed = Nie udało się odczytać historii
vcs-log-empty = Brak commitów
vcs-log-no-match = Żaden commit nie pasuje do filtra
vcs-log-details = Szczegóły commitu
vcs-log-authored = { $author }, { $date }
vcs-log-merge-of = Scalenie { $count } rodziców

## Porównywanie
vcs-diff = Różnice
vcs-diff-tab = { $file } (różnice)
vcs-diff-loading = Obliczanie różnic…
vcs-diff-failed = Nie udało się obliczyć różnic
vcs-diff-no-changes = Plik nie ma zmian
vcs-diff-side-by-side = Obok siebie
vcs-diff-unified = Ujednolicony
vcs-diff-next-change = Następna zmiana (F7)
vcs-diff-previous-change = Poprzednia zmiana (Shift+F7)

## Scalanie
vcs-merge = Scalanie
vcs-merge-tab = { $file } (scalanie)
vcs-merge-loading = Odczytywanie konfliktów…
vcs-merge-failed = Nie udało się odczytać konfliktów
vcs-merge-no-conflicts = Brak konfliktów scalania.
vcs-merge-no-conflicts-in-file = Ten plik nie ma konfliktów scalania
vcs-merge-ours = Twoje ({ $label })
vcs-merge-theirs = Ich ({ $label })
vcs-merge-base = Wersja bazowa
vcs-merge-result = Wynik
vcs-merge-unresolved = Nierozwiązany konflikt
vcs-merge-accept-left = Przyjmij lewe
vcs-merge-accept-right = Przyjmij prawe
vcs-merge-accept-both = Przyjmij oba
vcs-merge-ignore = Pomiń
vcs-merge-next-conflict = Następny konflikt (F7)
vcs-merge-previous-conflict = Poprzedni konflikt (Shift+F7)
vcs-merge-counter = Konflikt { $current } z { $total } · nierozwiązane: { $unresolved }
vcs-merge-show-base = Pokaż bazę
vcs-merge-apply = Zastosuj
vcs-merge-done = Rozwiązano
vcs-merge-applied = { $file }: konflikty rozwiązane

## Etap 9: okno Commit — częściowe commity, listy zmian, wycofywanie, półka, schowek
vcs-amend-commit = Popraw commit
vcs-commit-and-push = Zatwierdź i wypchnij…
vcs-hunk-modified = Wiersze { $start }–{ $end } · zmienione
vcs-hunk-added = Wiersze { $start }–{ $end } · dodane
vcs-hunk-deleted = { $count ->
    [one] Usunięto { $count } wiersz po wierszu { $line }
    [few] Usunięto { $count } wiersze po wierszu { $line }
   *[other] Usunięto { $count } wierszy po wierszu { $line }
}
vcs-nothing-selected = Najpierw zaznacz pliki.
vcs-rollback-title = Wycofaj zmiany
vcs-rollback-confirm = { $count ->
    [one] Odrzucić zmiany w { $count } pliku? Tej operacji nie można cofnąć.
   *[other] Odrzucić zmiany w { $count } plikach? Tej operacji nie można cofnąć.
}
vcs-rolled-back = { $count ->
    [one] Wycofano zmiany w { $count } pliku
   *[other] Wycofano zmiany w { $count } plikach
}
vcs-shelf-name = Nazwa półki
vcs-shelve = Odłóż
vcs-shelved = { $count ->
    [one] Odłożono { $count } plik na półkę „{ $name }”
    [few] Odłożono { $count } pliki na półkę „{ $name }”
   *[other] Odłożono { $count } plików na półkę „{ $name }”
}
vcs-stash = Schowaj
vcs-stash-message = Opis
vcs-stash-message-placeholder = WIP (opcjonalnie)
vcs-stash-untracked = Uwzględnij pliki niewersjonowane
vcs-stashed = Zmiany schowane
vcs-name-empty = Podaj nazwę.
vcs-new-changelist = Nowa lista zmian…
vcs-delete-changelist = Usuń listę zmian
vcs-changelist-name = Nazwa listy zmian
vcs-changelists-existing = Istniejące listy zmian: { $lists }
vcs-move-to-changelist = Przenieś do listy zmian
vcs-move = Przenieś
vcs-create = Utwórz

## Etap 9: znaczniki zmian na marginesie
vcs-change-modified = Zmienione wiersze { $start }–{ $end }
vcs-change-added = Dodane wiersze { $start }–{ $end }
vcs-change-deleted = { $count ->
    [one] Usunięto { $count } wiersz
    [few] Usunięto { $count } wiersze
   *[other] Usunięto { $count } wierszy
}
vcs-change-copy = Kopiuj poprzedni tekst

## Etap 9: gałęzie
vcs-branches-title = Gałęzie Git
vcs-branches-search-placeholder = Szukaj gałęzi i akcji
vcs-branches-no-match = Brak pasujących gałęzi i akcji
vcs-branch-checkout = Przełącz
vcs-branch-new-from = Nowa gałąź z „{ $branch }”…
vcs-branch-checkout-rebase = Przełącz i przenieś na „{ $current }” (rebase)
vcs-branch-rebase-onto = Przenieś „{ $current }” na „{ $branch }” (rebase)
vcs-branch-merge-into = Scal „{ $branch }” z „{ $current }”
vcs-branch-push = Wypchnij…
vcs-branch-rename = Zmień nazwę…
vcs-branch-delete = Usuń
vcs-branch-rename-title = Zmień nazwę gałęzi
vcs-branch-delete-title = Usuń gałąź
vcs-branch-not-merged = Gałąź „{ $branch }” nie jest w pełni scalona. Usunąć ją mimo to? Jej nie scalone commity mogą zostać utracone.
vcs-branch-force-delete = Usuń mimo to
vcs-branch-created = Utworzono gałąź { $branch }
vcs-branch-deleted = Usunięto gałąź { $branch }
vcs-branch-renamed = Zmieniono nazwę gałęzi na { $branch }
vcs-branch-exists = Gałąź o nazwie „{ $branch }” już istnieje.
vcs-branch-name-empty = Podaj nazwę gałęzi.
vcs-branch-name-invalid = To nie jest poprawna nazwa gałęzi (bez spacji, „..”, „~”, „^”, „:”, „?”, „*”, „[”, „\” i bez „-” na początku).
vcs-new-branch-name = Nazwa nowej gałęzi
vcs-new-branch-from = Zaczyna się od { $branch }
vcs-new-branch-checkout = Przełącz na gałąź
vcs-rename = Zmień nazwę
vcs-checked-out = Przełączono na { $branch }
vcs-checkout = Przełącz
vcs-checkout-revision = Przełącz na tag lub rewizję…
vcs-checkout-revision-label = Tag, gałąź lub skrót commita
vcs-checkout-revision-placeholder = v1.0 lub 3f2a9c1
vcs-revision-empty = Podaj tag lub rewizję.

## Etap 9: operacje sieciowe i inne
vcs-op-fetch = Pobieranie zmian
vcs-op-pull = Aktualizowanie projektu
vcs-op-push = Wypychanie
vcs-op-clone = Klonowanie
vcs-op-checkout = Przełączanie
vcs-op-merge = Scalanie
vcs-op-rebase = Przenoszenie (rebase)
vcs-op-other = Wykonywanie polecenia Git
vcs-op-done = Gotowe
vcs-op-aborted = Operację przerwano
vcs-update-from = Zaktualizuj bieżącą gałąź z { $target }:
vcs-update-merge = Scal przychodzące zmiany z bieżącą gałęzią
vcs-update-rebase = Przenieś bieżącą gałąź na przychodzące zmiany (rebase)
vcs-push = Wypchnij
vcs-push-commits = { $count ->
    [one] { $count } commit
    [few] { $count } commity
   *[other] { $count } commitów
}
vcs-push-force = Wymuś wypchnięcie (--force-with-lease)
vcs-state-merging = Trwa scalanie
vcs-state-rebasing = Trwa rebase
vcs-state-rebasing-step = Rebase { $step }/{ $total }
vcs-state-cherry-picking = Trwa cherry-pick
vcs-state-reverting = Trwa odwracanie commitów
vcs-state-bisecting = Trwa bisekcja
vcs-state-conflicts = { $count ->
    [one] { $count } plik z konfliktem
    [few] { $count } pliki z konfliktami
   *[other] { $count } plików z konfliktami
}
vcs-continue = Kontynuuj
vcs-abort = Przerwij
vcs-abort-confirm = Przerwać trwającą operację? Repozytorium wróci do stanu sprzed jej rozpoczęcia.
vcs-close = Zamknij
vcs-accept-yours = Przyjmij swoje
vcs-accept-theirs = Przyjmij ich
vcs-merge-file = Scal…
vcs-conflicts-all-resolved = Wszystkie konflikty rozwiązane. Kontynuuj, aby zakończyć operację.

## Etap 9: log Git, Adnotacje, historia pliku, Schowki i półka, historia lokalna
menu-local-history = Historia lokalna
action-show-git-log = Pokaż log Git
action-annotate-with-git-blame = Adnotacje (git blame)
action-toggle-inline-blame = Przełącz blame w wierszu
action-show-file-history = Pokaż historię
action-show-local-history = Pokaż historię lokalną
action-show-stashes-and-shelf = Schowki i półka
vcs-no-active-file = Najpierw otwórz plik w edytorze.
vcs-diff-tab-revision = { $file } ({ $revision })
vcs-log-tab = Log
vcs-log-author-placeholder = Autor
vcs-log-path-placeholder = Ścieżka
vcs-log-since-filter = Filtruj według daty
vcs-log-since-any = Dowolny czas
vcs-log-since-day = Ostatnie 24 godziny
vcs-log-since-week = Ostatnie 7 dni
vcs-log-since-month = Ostatnie 30 dni
vcs-log-since-year = Ostatni rok
vcs-log-details-loading = Odczytywanie commita…
vcs-log-authored-by = { $author } <{ $email }>, { $date }
vcs-log-committed-by = zatwierdził { $committer }, { $date }
vcs-log-in-branches = W { $count ->
    [one] { $count } gałęzi
   *[other] { $count } gałęziach
}: { $branches }
vcs-log-copy-revision = Kopiuj numer rewizji
vcs-log-show-changes = Pokaż zmiany
vcs-log-checkout-revision = Przełącz na rewizję
vcs-log-new-branch-menu = Nowa gałąź…
vcs-log-new-tag-menu = Nowy tag…
vcs-log-cherry-pick = Cherry-pick
vcs-log-revert-commit = Odwróć commit
vcs-log-reset-menu = Resetuj bieżącą gałąź do tego miejsca…
vcs-log-new-branch = Nowa gałąź
vcs-log-branch-name = Nazwa gałęzi
vcs-log-new-tag = Nowy tag
vcs-log-tag-name = Nazwa tagu
vcs-log-create = Utwórz
vcs-log-checked-out = Przełączono na { $revision }
vcs-log-branch-created = Utworzono gałąź { $branch }
vcs-log-tag-created = Utworzono tag { $tag }
vcs-log-reset-title = Resetuj bieżącą gałąź
vcs-log-reset-message = Zresetuj bieżącą gałąź do { $revision }:
vcs-log-reset-soft = Soft
vcs-log-reset-soft-note = Pliki i indeks zostają bez zmian; zmiany późniejszych commitów trafiają do indeksu.
vcs-log-reset-mixed = Mixed
vcs-log-reset-mixed-note = Pliki zostają bez zmian; indeks jest resetowany.
vcs-log-reset-hard = Hard
vcs-log-reset-hard-note = Pliki i indeks są resetowane; wszystkie lokalne zmiany przepadają.
vcs-log-reset-keep = Keep
vcs-log-reset-keep-note = Pliki i indeks są resetowane; lokalne zmiany zostają, jeśli nie powodują konfliktu.
vcs-log-reset-ok = Resetuj
vcs-log-reset-done = Zresetowano bieżącą gałąź do { $revision }
vcs-annotate = Adnotacje
vcs-annotate-uncommitted = Jeszcze niezatwierdzone
vcs-annotate-inline = { $author }, { $time } • { $subject }
vcs-annotate-inline-uncommitted = Ty • Niezatwierdzone zmiany
vcs-history = Historia pliku
vcs-history-tab = Historia: { $file }
vcs-history-failed = Nie udało się odczytać historii
vcs-history-empty = Żaden commit nie zmienił tego pliku
vcs-history-compare-with-local = Porównaj z lokalną wersją
vcs-history-vs-local = { $revision } ↔ lokalna
vcs-stash-shelf = Schowki i półka
vcs-stashes = Schowki
vcs-stashes-empty = Brak schowków
vcs-shelf = Półka
vcs-shelf-empty = Nic nie odłożono na półkę
vcs-stash-apply = Zastosuj
vcs-stash-pop = Zdejmij
vcs-stash-drop = Usuń
vcs-stash-dropped = Usunięto „{ $stash }”
vcs-shelf-unshelve = Zdejmij z półki
vcs-shelf-unshelve-keep = Zdejmij i zachowaj
vcs-shelf-delete = Usuń
vcs-shelf-deleted = Usunięto półkę „{ $shelf }”
vcs-local-history = Historia lokalna
vcs-local-history-tab = Historia lokalna: { $file }
vcs-local-history-failed = Nie udało się odczytać historii lokalnej
vcs-local-history-empty = Ten plik nie ma jeszcze historii lokalnej. Migawki powstają przy każdym zapisie.
vcs-local-history-saved = Zapisano
vcs-local-history-revert = Przywróć
vcs-local-history-reverted = Przywrócono wersję z { $time }
vcs-local-history-before-revert = Przed przywróceniem z historii lokalnej
vcs-local-history-before-reset = Przed resetem
vcs-local-history-before-checkout = Przed przełączeniem
vcs-local-history-before-cherry-pick = Przed cherry-pickiem
vcs-local-history-before-revert-commit = Przed odwróceniem commita
vcs-local-history-before-unstash = Przed zastosowaniem schowka
vcs-local-history-before-unshelve = Przed zdjęciem z półki
vcs-local-history-before-replace = Przed zamianą w plikach
