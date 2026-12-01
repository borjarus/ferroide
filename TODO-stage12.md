# Etap 12 — do dokończenia

Stan na 2026-11-30: etap 12 jest zaimplementowany, ale **niezacommitowany**.
Ostatni commit to `9e5c9ba` (etap 11). Testy przechodzą, clippy
`-D warnings` jest czysty, `cargo fmt` zastosowany.
Szczegóły i odstępstwa od planu: `docs/STATUS.md` (sekcja Stage 12).

## 1. Bazy danych na prawdziwych serwerach (najważniejsze)

Sterowniki PostgreSQL, MySQL/MariaDB i SQL Server kompilują się, ale nie
były uruchomione na żadnym serwerze. Testy w `crates/ferro_tools_db/tests/db.rs`
włączają się po ustawieniu zmiennych:

```sh
# np. przez Docker:
docker run -d --name pg    -e POSTGRES_PASSWORD=ferro -p 5432:5432 postgres:16
docker run -d --name mysql -e MYSQL_ROOT_PASSWORD=ferro -e MYSQL_DATABASE=ferro -p 3306:3306 mysql:8.4
docker run -d --name mssql -e ACCEPT_EULA=Y -e MSSQL_SA_PASSWORD='Ferro_12345' -p 1433:1433 mcr.microsoft.com/mssql/server:2022-latest

export FERRO_DB_PG_URL=postgres://postgres:ferro@localhost:5432/postgres
export FERRO_DB_MYSQL_URL=mysql://root:ferro@localhost:3306/ferro
export FERRO_DB_MSSQL='server=tcp:localhost,1433;user=sa;password=Ferro_12345;TrustServerCertificate=true'

cargo test -p ferro_tools_db --test db
```

- [x] PostgreSQL — testy przechodzą (16, 2026-12-01)
- [x] MySQL / MariaDB — testy przechodzą (MySQL 8.4, MariaDB 11; poprawka: `mysql-rsa` w sqlx)
- [x] SQL Server — testy przechodzą (2022; poprawka: connection string z `user=` nie jest już nadpisywany logowaniem Windows)
- [ ] Ręcznie w aplikacji: dodać źródło, rozwinąć schemat, zapytanie w konsoli,
      przewijanie dużego wyniku (doładowywanie stron), edycja komórki + zatwierdzenie,
      eksport CSV/JSON, anulowanie długiego zapytania

## 2. CI

- [ ] Wypchnąć i sprawdzić, czy nowy job `databases` w `.github/workflows/ci.yml`
      (usługi postgres:16, mysql:8.4, mssql 2022) przechodzi

## 3. Licencje

- [~] `cargo install cargo-deny` i `cargo deny check` — sprawdzić nowe zależności
      (sqlx, tiberius, rusqlite, reqwest, bollard, encoding_rs) względem `deny.toml`
      — licencje/bany/źródła OK; zaktualizowano tokio 1.54.1, rustix 1.1.6, url 2.5.9;
      zostaje RUSTSEC-2026-0620 (curve25519-dalek 4.1.3 przez ed25519-dalek, etap 11,
      dotyczy tylko kompilacji na nightly) — do decyzji: ignore w `deny.toml`

## 4. Ręczne sprawdzenie UI (testy były tylko bezokienkowe)

- [ ] HTTP Client: plik `.http`, ▶ przy żądaniu, środowiska z `http-client.env.json`,
      zakładka HTTP Responses, historia
- [ ] Docker: węzeł Docker w oknie Services (wymaga działającego Docker Desktop),
      lista kontenerów/obrazów, start/stop, logi, inspect
- [ ] Podgląd Markdown: otwieranie obok edytora, odświeżanie przy pisaniu, linki i obrazy

## 5. Pomiar DoD na słabym profilu

- [ ] Powtórzyć pomiar startu i RSS (zwykły projekt vs projekt z plikami narzędzi)
      na słabszym sprzęcie. Wyniki z tego komputera: 286 ms / 101,6 MB vs
      291 ms / 100,9 MB, runtime w tle nie startuje. Uzupełnić `docs/STATUS.md`.

## 6. Commit

- [ ] Po weryfikacji zacommitować, proponowany komunikat:
      `feat(tools): Stage 12 database tools, HTTP client, Docker and Markdown preview`
- [ ] Usunąć ten plik (albo nie dodawać go do commita)

## Świadomie odłożone (opcjonalnie, nie blokuje etapu)

- Kolorowanie składni `.http` (brak gramatyki w paczce `lang-http`)
- Skrypty JS w odpowiedziach HTTP (`> {% … %}`) — obecnie pomijane
- Hasła w pliku zamiast w systemowym pęku kluczy (keychain)
- W skrypcie z wieloma zapytaniami doładować można tylko ostatni wynik
- Diagramy Mermaid w podglądzie Markdown (P2)
