<img src="searchmate-rs/assets/icon-small.png" alt="" width="48">

# SearchMate

Lighter tools for Windows in one small app: search, files, PDFs, photos, screenshots and tasks.

Website: [searchmate.dev](https://searchmate.dev)

Press `Ctrl+Space` anywhere, type a few letters and press Enter. Files, folders and apps show up as you type.

**[Download SearchMate](https://github.com/A-Shalchian/SearchMate/releases/latest)** (8 MB, free, Windows 10 and 11, 64-bit)

![The search bar with a preview of a file](assets/changelog/search-preview.png)

## Search

- Finds files, folders and apps while you type. New files show up right away.
- `Ctrl+P` shows what is in a file without opening it.
- `type:pdf`, `size:>10mb` and `date:week` narrow the list.

| Key | What it does |
|-----|--------------|
| `Enter` | Open |
| `Alt+Enter` | Show in the file explorer |
| `Ctrl+Enter` | Open in VS Code |
| `Ctrl+Shift+Enter` | Open a terminal there |
| `Ctrl+Shift+C` | Copy the path |
| `Ctrl+,` | Settings |

## File explorer

![The file explorer](assets/changelog/home.png)

- Tabs and two panes side by side.
- `Space` previews PDFs, videos, photos and code.
- `Ctrl+Z` brings back files you deleted to the Recycle Bin.
- Opens ZIP, 7z and RAR files.
- `text:invoice` in its search box looks inside code, notes, PDFs and Office files.
- `Ctrl+K` runs any command by name.
- Finds duplicate files and compares two folders.
- Shows Git changes and color tags.
- Opens phones on a USB cable and servers over SFTP.

You can make it the main one in the settings, so `Win+E` and folders from other apps open in it. You can switch back at any time.

The disk space map shows what fills a folder:

![The disk space map](assets/changelog/space-map.png)

## Look

Light or dark, six colors, four text sizes, and a see-through window if you like that.

![The settings](assets/changelog/settings.png)

## More tools

The first screen asks which ones you want. The settings have a switch for each.

- Screenshots with `F9`: click a window or draw a box, add arrows and text, then copy or save
- A photo viewer
- A PDF viewer that can sign, change text and save as Word
- A small task manager
- `Space` previews on the desktop
- A faster "Open with"

![A screenshot with an arrow and a box drawn on it](assets/changelog/screenshots.png)

The [changelog](CHANGELOG.md) says what each version has.

## If Windows warns you

Windows may say "Windows protected your PC" when you open the installer, because the app is not signed. Click **More info**, then **Run anyway**. The code is all here if you want to read it or build it yourself.

## Build it yourself

Install [Rust](https://rustup.rs), then:

```bash
cd searchmate-rs
cargo build --release
```

To make the installer, run `npm install` in the main folder and then `searchmate-rs/packaging/build.sh` in Git Bash.

## Found a problem?

[Open an issue](https://github.com/A-Shalchian/SearchMate/issues) and say what you did and what happened.

## License

[MIT](LICENSE). Made by Arash Shalchian.
