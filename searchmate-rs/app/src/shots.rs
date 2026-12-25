use crate::on_ui_thread;
use std::io::BufRead;

/// Takes one instruction per line, so pictures for the changelog can be made without touching the mouse.
pub fn listen() {
    std::thread::spawn(|| {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            on_ui_thread(move |app| {
                let (word, rest) = line.split_once(' ').unwrap_or((&line, ""));
                match word {
                    "go" => app.pane().go_to(rest),
                    "side" => drop(app.activate(rest.parse().unwrap_or(0))),
                    "find" => {
                        app.pane().query_changed(rest);
                        app.pane().update_chrome();
                    }
                    "row" => app.pane().select(rest.parse().unwrap_or(0)),
                    "palette" => {
                        app.open_palette();
                        app.ui.set_palette_text(rest.into());
                        app.palette_changed(rest);
                    }
                    "keep-one" => app.keep_one(),
                    "quit" => app.quit(),
                    _ => app.command(&line),
                }
            });
        }
    });
}
