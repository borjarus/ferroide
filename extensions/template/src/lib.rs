//! A FerroIDE extension. See `docs/extensions.md` for the manifest, the
//! API and the permissions.

use ferro_extension_api::{self as ferro, Context, Extension, Outcome, PanelContent, PanelItem};

#[derive(Default)]
struct MyExtension {
    greetings: u32,
}

impl Extension for MyExtension {
    fn run_action(&mut self, id: &str, cx: Context) -> ferro::Result<Outcome> {
        match id {
            "hello" => {
                self.greetings += 1;
                let file = cx.file.unwrap_or_else(|| "no file".into());
                Ok(Outcome::info(format!("Hello #{} from {file}", self.greetings)).and_refresh())
            }
            other => Err(format!("unknown action {other}")),
        }
    }

    fn panel_content(&mut self, _panel: &str, _cx: Context) -> ferro::Result<PanelContent> {
        Ok(PanelContent {
            items: vec![PanelItem::new("count", format!("{} greetings", self.greetings)).icon("info")],
            empty_text: None,
        })
    }
}

ferro::register_extension!(MyExtension);
