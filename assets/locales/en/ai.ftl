## FerroIDE — Stage 13: the AI Assistant (chat, inline completion,
## explain and transform a selection, commit messages, data control).
## Every message here must also exist in pl/ai.ftl (checked by tests).

tool-ai = AI Assistant

## Actions
action-toggle-ai-assistant = AI Assistant
action-ai-new-chat = New AI Chat
action-ai-explain-selection = Explain Selection with AI
action-ai-transform-selection = Transform Selection with AI…
action-ai-generate-commit-message = Generate Commit Message with AI
action-ai-show-request-log = AI Request Log

## Availability
ai-disabled = The AI Assistant is off. Turn it on in Settings › AI Assistant.
ai-not-configured = The AI Assistant is not set up: { $reason }.
ai-open-settings = Open AI Settings
ai-select-code = Select the code first.
ai-file-excluded = This file is excluded from the AI Assistant ([ai] exclude or .aiignore).

## Chat
ai-chat-placeholder = Ask about your code… (Enter sends, Shift+Enter for a new line)
ai-chat-send = Send
ai-chat-stop = Stop
ai-chat-stopped = Stopped.
ai-chat-cancelled = The answer was cancelled.
ai-chat-thinking = Thinking…
ai-chat-empty = Ask the AI Assistant
ai-chat-empty-hint = Questions carry the project's layout and, when ticked, the active file. Nothing is sent before you press Send.
ai-chat-include-file = Include { $file }
ai-chat-file-excluded = { $file } is excluded
ai-chat-no-file = No file is open
ai-explain-shown = Explain the selection in { $place }
ai-answer-truncated = The answer reached its length limit.
ai-answer-refused = The model declined to answer.
ai-answer-refused-why = The model declined to answer: { $why }

## Consent: what is sent
ai-consent-title = Send to the AI Assistant?
ai-consent-destination = To { $provider }, model { $model }
ai-consent-attached = Attached from your project
ai-consent-no-context = Only your message.
ai-consent-chars = { $count } characters
ai-consent-show-request = Show the exact request
ai-consent-hide-request = Hide the request
ai-consent-dont-ask = Don't ask again (Settings › AI Assistant turns it back on)
ai-consent-send = Send

## Transform Selection
ai-transform-selection = { $count } characters selected in { $file }
ai-transform-placeholder = What to do, e.g. "add error handling", "convert to async"
ai-transform-generate = Generate
ai-transform-replace = Replace Selection
ai-transform-changed = The selection changed meanwhile; generate again.

## Commit messages
ai-commit-nothing = Check the changes the message should describe.

## Request log
ai-log-description = Every request sent to the AI provider in this session, inline completions included. API keys are hidden.
ai-log-empty = Nothing has been sent yet.
ai-log-pending = In progress…
ai-log-received = { $count } characters received
ai-log-clear = Clear
ai-log-refresh = Refresh
ai-log-close = Close
ai-feature-chat = Chat
ai-feature-inline-completion = Inline completion
ai-feature-explain = Explain
ai-feature-transform = Transform
ai-feature-commit-message = Commit message
ai-feature-test-connection = Test connection

## Settings
settings-page-ai = AI Assistant
settings-field-ai-enabled = Enable the AI Assistant
settings-field-ai-enabled-desc = Off by default. While off, nothing is loaded, read or sent.
settings-field-ai-provider = Provider
settings-field-ai-provider-desc = Anthropic (Claude), any OpenAI-compatible server (OpenAI, LM Studio, vLLM, llama.cpp, OpenRouter), or a local Ollama.
settings-field-ai-inline-completion = Inline completion
settings-field-ai-inline-completion-desc = Suggest code as grey text while you type; Tab accepts, typing on dismisses.
settings-field-ai-inline-delay = Inline completion delay (ms)
settings-field-ai-inline-delay-desc = How long typing must pause before a suggestion is asked for.
settings-field-ai-confirm-before-sending = Show what is sent and ask first
settings-field-ai-confirm-before-sending-desc = Before each chat, explain or commit message request. Inline completions are listed in the AI Request Log.
settings-ai-provider-anthropic = Anthropic (Claude)
settings-ai-provider-openai = OpenAI-compatible
settings-ai-provider-ollama = Ollama (local)
ai-settings-model = Model
ai-settings-model-hint = Empty uses the provider's default (Anthropic: claude-opus-5-5). OpenAI-compatible servers and Ollama need a model name.
ai-settings-model-placeholder = claude-opus-5-5, gpt-…, qwen2.5-coder:7b
ai-settings-inline-model = Inline completion model
ai-settings-inline-model-hint = A faster model for suggestions while typing; empty uses the model above.
ai-settings-inline-model-placeholder = Same as the model
ai-settings-base-url = Server
ai-settings-base-url-hint = Empty uses the provider's: https://api.anthropic.com, https://api.openai.com/v1, http://localhost:11434.
ai-settings-base-url-placeholder = Provider default
ai-settings-key-env = API key variable
ai-settings-key-env-hint = The environment variable holding the key; empty uses ANTHROPIC_API_KEY or OPENAI_API_KEY.
ai-settings-key-env-placeholder = ANTHROPIC_API_KEY
ai-settings-api-key = API key
ai-settings-api-key-placeholder = Paste a key to save it in FerroIDE's data folder (never in settings.toml)
ai-settings-save-key = Save Key
ai-settings-forget-key = Forget Saved Key
ai-settings-key-from-env = Using the key from { $name }.
ai-settings-key-saved = Using the saved key.
ai-settings-key-missing = No key yet: set the variable or save a key.
ai-settings-key-not-needed = Ollama needs no key.
ai-settings-exclude = Never send these files
ai-settings-exclude-hint = One glob pattern per line, matched against the path in the project and the file name (**/ matches any folder). The project's .aiignore (gitignore syntax) adds more.
ai-settings-test = Test Connection
ai-settings-test-passed = Connected. The model answered: { $answer }
ai-settings-privacy = Requests go straight from FerroIDE to the server above. FerroIDE keeps no copy beyond the session's AI Request Log.
