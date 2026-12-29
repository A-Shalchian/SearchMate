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

/// The same for the other windows. `save` draws the window into a file, so it does not have to be on a screen.
pub fn follow<T: slint::ComponentHandle + 'static>(ui: &T, tell: impl Fn(&str, &str) + Send + Copy + 'static) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let (word, rest) = line.split_once(' ').unwrap_or((&line, ""));
                if word == "save" {
                    let picture = ui.window().take_snapshot().expect("a picture of the window");
                    // A TGA file, which needs no library to write.
                    let pixels = picture.as_bytes().chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]);
                    let mut file = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                    file.extend((picture.width() as u16).to_le_bytes());
                    file.extend((picture.height() as u16).to_le_bytes());
                    file.extend([32, 0x28]);
                    file.extend(pixels);
                    std::fs::write(rest, file).expect("the picture is saved");
                } else {
                    tell(word, rest);
                }
            });
        }
    });
}
