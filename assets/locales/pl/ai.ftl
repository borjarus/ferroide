## FerroIDE — etap 13: Asystent AI (czat, uzupełnianie w linii,
## wyjaśnianie i przekształcanie zaznaczenia, komunikaty commitów,
## kontrola danych). Każdy komunikat musi istnieć też w en/ai.ftl.

tool-ai = Asystent AI

## Akcje
action-toggle-ai-assistant = Asystent AI
action-ai-new-chat = Nowy czat AI
action-ai-explain-selection = Wyjaśnij zaznaczenie z AI
action-ai-transform-selection = Przekształć zaznaczenie z AI…
action-ai-generate-commit-message = Wygeneruj komunikat commita z AI
action-ai-show-request-log = Dziennik żądań AI

## Dostępność
ai-disabled = Asystent AI jest wyłączony. Włącz go w Ustawienia › Asystent AI.
ai-not-configured = Asystent AI nie jest skonfigurowany: { $reason }.
ai-open-settings = Otwórz ustawienia AI
ai-select-code = Najpierw zaznacz kod.
ai-file-excluded = Ten plik jest wykluczony z Asystenta AI ([ai] exclude lub .aiignore).

## Czat
ai-chat-placeholder = Zapytaj o swój kod… (Enter wysyła, Shift+Enter — nowa linia)
ai-chat-send = Wyślij
ai-chat-stop = Zatrzymaj
ai-chat-stopped = Zatrzymano.
ai-chat-cancelled = Odpowiedź została anulowana.
ai-chat-thinking = Myślę…
ai-chat-empty = Zapytaj Asystenta AI
ai-chat-empty-hint = Pytania zawierają układ projektu i — jeśli zaznaczysz — aktywny plik. Nic nie jest wysyłane, zanim naciśniesz Wyślij.
ai-chat-include-file = Dołącz { $file }
ai-chat-file-excluded = { $file } jest wykluczony
ai-chat-no-file = Żaden plik nie jest otwarty
ai-explain-shown = Wyjaśnij zaznaczenie w { $place }
ai-answer-truncated = Odpowiedź osiągnęła limit długości.
ai-answer-refused = Model odmówił odpowiedzi.
ai-answer-refused-why = Model odmówił odpowiedzi: { $why }

## Zgoda: co jest wysyłane
ai-consent-title = Wysłać do Asystenta AI?
ai-consent-destination = Do { $provider }, model { $model }
ai-consent-attached = Dołączone z projektu
ai-consent-no-context = Tylko Twoja wiadomość.
ai-consent-chars = { $count } znaków
ai-consent-show-request = Pokaż dokładne żądanie
ai-consent-hide-request = Ukryj żądanie
ai-consent-dont-ask = Nie pytaj ponownie (włączysz to w Ustawienia › Asystent AI)
ai-consent-send = Wyślij

## Przekształcanie zaznaczenia
ai-transform-selection = Zaznaczono { $count } znaków w { $file }
ai-transform-placeholder = Co zrobić, np. „dodaj obsługę błędów”, „zamień na async”
ai-transform-generate = Generuj
ai-transform-replace = Zastąp zaznaczenie
ai-transform-changed = Zaznaczenie zmieniło się w międzyczasie; wygeneruj ponownie.

## Komunikaty commitów
ai-commit-nothing = Zaznacz zmiany, które komunikat ma opisać.

## Dziennik żądań
ai-log-description = Wszystkie żądania wysłane do dostawcy AI w tej sesji, łącznie z uzupełnianiem w linii. Klucze API są ukryte.
ai-log-empty = Nic jeszcze nie wysłano.
ai-log-pending = W toku…
ai-log-received = Odebrano { $count } znaków
ai-log-clear = Wyczyść
ai-log-refresh = Odśwież
ai-log-close = Zamknij
ai-feature-chat = Czat
ai-feature-inline-completion = Uzupełnianie w linii
ai-feature-explain = Wyjaśnienie
ai-feature-transform = Przekształcenie
ai-feature-commit-message = Komunikat commita
ai-feature-test-connection = Test połączenia

## Ustawienia
settings-page-ai = Asystent AI
settings-field-ai-enabled = Włącz Asystenta AI
settings-field-ai-enabled-desc = Domyślnie wyłączony. Wyłączony niczego nie ładuje, nie czyta ani nie wysyła.
settings-field-ai-provider = Dostawca
settings-field-ai-provider-desc = Anthropic (Claude), dowolny serwer zgodny z OpenAI (OpenAI, LM Studio, vLLM, llama.cpp, OpenRouter) albo lokalna Ollama.
settings-field-ai-inline-completion = Uzupełnianie w linii
settings-field-ai-inline-completion-desc = Podpowiada kod szarym tekstem podczas pisania; Tab akceptuje, dalsze pisanie odrzuca.
settings-field-ai-inline-delay = Opóźnienie uzupełniania (ms)
settings-field-ai-inline-delay-desc = Jak długo musi trwać przerwa w pisaniu, zanim zostanie poproszona podpowiedź.
settings-field-ai-confirm-before-sending = Pokaż, co jest wysyłane, i pytaj najpierw
settings-field-ai-confirm-before-sending-desc = Przed każdym żądaniem czatu, wyjaśnienia lub komunikatu commita. Uzupełnianie w linii jest widoczne w dzienniku żądań AI.
settings-ai-provider-anthropic = Anthropic (Claude)
settings-ai-provider-openai = Zgodny z OpenAI
settings-ai-provider-ollama = Ollama (lokalnie)
ai-settings-model = Model
ai-settings-model-hint = Puste oznacza model domyślny dostawcy (Anthropic: claude-opus-5-5). Serwery zgodne z OpenAI i Ollama wymagają nazwy modelu.
ai-settings-model-placeholder = claude-opus-5-5, gpt-…, qwen2.5-coder:7b
ai-settings-inline-model = Model do uzupełniania w linii
ai-settings-inline-model-hint = Szybszy model do podpowiedzi podczas pisania; puste — model powyżej.
ai-settings-inline-model-placeholder = Taki sam jak model
ai-settings-base-url = Serwer
ai-settings-base-url-hint = Puste oznacza serwer dostawcy: https://api.anthropic.com, https://api.openai.com/v1, http://localhost:11434.
ai-settings-base-url-placeholder = Domyślny dostawcy
ai-settings-key-env = Zmienna z kluczem API
ai-settings-key-env-hint = Zmienna środowiskowa z kluczem; puste — ANTHROPIC_API_KEY lub OPENAI_API_KEY.
ai-settings-key-env-placeholder = ANTHROPIC_API_KEY
ai-settings-api-key = Klucz API
ai-settings-api-key-placeholder = Wklej klucz, aby zapisać go w folderze danych FerroIDE (nigdy w settings.toml)
ai-settings-save-key = Zapisz klucz
ai-settings-forget-key = Usuń zapisany klucz
ai-settings-key-from-env = Używany jest klucz ze zmiennej { $name }.
ai-settings-key-saved = Używany jest zapisany klucz.
ai-settings-key-missing = Brak klucza: ustaw zmienną lub zapisz klucz.
ai-settings-key-not-needed = Ollama nie wymaga klucza.
ai-settings-exclude = Nigdy nie wysyłaj tych plików
ai-settings-exclude-hint = Jeden wzorzec glob w linii, dopasowywany do ścieżki w projekcie i nazwy pliku (**/ pasuje do dowolnego folderu). Plik .aiignore projektu (składnia gitignore) dodaje kolejne.
ai-settings-test = Testuj połączenie
ai-settings-test-passed = Połączono. Model odpowiedział: { $answer }
ai-settings-privacy = Żądania trafiają bezpośrednio z FerroIDE do serwera powyżej. FerroIDE nie przechowuje kopii poza dziennikiem żądań AI bieżącej sesji.
