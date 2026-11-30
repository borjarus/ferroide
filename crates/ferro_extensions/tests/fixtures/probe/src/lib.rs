//! The host's test extension.

use ferro_extension_api::{
    self as ferro, Command, Context, Extension, Level, Outcome, PanelContent, PanelItem, host,
};

#[derive(Default)]
struct Probe {
    calls: u32,
}

impl Extension for Probe {
    fn activate(&mut self) -> ferro::Result<()> {
        host::log(Level::Info, "probe activated");
        Ok(())
    }

    fn run_action(&mut self, id: &str, cx: Context) -> ferro::Result<Outcome> {
        self.calls += 1;
        match id {
            "echo" => Ok(Outcome::replace_selection(
                cx.selection.unwrap_or_default().to_uppercase(),
            )),
            "count" => Ok(Outcome::info(self.calls.to_string())),
            "read" => host::read_file("data.txt").map(Outcome::info),
            "read-outside" => host::read_file("../outside.txt").map(Outcome::info),
            "list" => host::list_dir(".").map(|e| Outcome::info(e.join(","))),
            "write" => host::write_file("out.txt", "written").map(|()| Outcome::info("ok")),
            "process" => {
                let command = Command::new("git").arg("--version");
                host::run_process(&command, None).map(|o| Outcome::info(o.stdout.trim().to_string()))
            }
            "network" => host::http_get("https://example.com/").map(|b| Outcome::info(b.len().to_string())),
            "setting" => Ok(Outcome::info(host::setting("greeting").unwrap_or_default())),
            "env" => Ok(Outcome::info(std::env::vars().count().to_string())),
            "wasi-fs" => Ok(Outcome::info(std::fs::read_to_string("/etc/hosts").is_ok().to_string())),
            "trap" => panic!("probe panicked on purpose"),
            "loop" => loop {
                self.calls = self.calls.wrapping_add(1);
                std::hint::black_box(&self.calls);
            },
            "hog" => {
                let mut blocks = Vec::new();
                loop {
                    blocks.push(vec![1u8; 1 << 20]);
                    std::hint::black_box(&blocks);
                }
            }
            other => Err(format!("unknown action {other}")),
        }
    }

    fn panel_content(&mut self, panel: &str, cx: Context) -> ferro::Result<PanelContent> {
        Ok(PanelContent {
            items: vec![
                PanelItem::new("root", panel).expanded(),
                PanelItem::new("child", "child")
                    .parent("root")
                    .detail(cx.project_root.unwrap_or_default())
                    .location("src/main.rs", 3),
            ],
            empty_text: None,
        })
    }

    fn panel_activate(&mut self, _panel: &str, item: &str, _cx: Context) -> ferro::Result<Outcome> {
        Ok(Outcome::info(format!("activated {item}")))
    }

    fn language_server_command(&mut self, server: &str, root: &str) -> ferro::Result<Command> {
        Ok(Command::new(format!("{server}-bin")).arg("--stdio").env("ROOT", root))
    }

    fn debug_adapter_command(&mut self, adapter: &str, _root: &str) -> ferro::Result<Command> {
        Ok(Command::new(adapter).arg("dap"))
    }
}

ferro::register_extension!(Probe);
