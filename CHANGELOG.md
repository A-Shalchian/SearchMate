# Changelog

## 1.5.2 (December 2026)

SearchMate now has five more tools in the same install. A first screen asks which ones you want, and the settings have a switch for each.

**PDF viewer.** Read, search, print and sign PDFs. You can add text, change text that is already there, save a PDF as a Word file, or make it smaller. Your original file stays as it is.

**Photo viewer.** Photos open at once. Arrow keys go to the next one, the wheel zooms, and R turns the photo.

**Preview with Space.** Select a file on the desktop or in a folder and press Space to see it large. It also shows what is inside a folder.

**Screenshots.** Press F9 and click a window or draw a box. You can add arrows, boxes, text and lines, or hide a part. Then copy or save it. Ctrl+A takes the whole monitor you clicked last, or all monitors when you switch that on in the settings.

![A box, an arrow and text drawn on a screenshot](assets/changelog/screenshots.png)

**Task manager.** Shows every program with its processor and memory use, and details about your computer. A switch in the settings opens it from the taskbar and with Ctrl+Shift+Esc instead of the one from Windows.

![The task manager](assets/changelog/task-manager.png)

**Open with.** The list of programs opens at once in its own window.

### Fixed

- Search: files from a folder you removed came back in the results.
- Search: some folders you added never showed up, for example one named "build" or "dist".
- Search: names to leave out needed the exact capital letters.
- Search: the bar was off centre on a second screen with another size of text.
- Settings: "Start with Windows" showed on when it was turned off in Windows.
- File explorer: it closed by itself when you closed the right pane while a server was still connecting.
- File explorer: after you deleted a search result, another file got selected.
- File explorer: Duplicate put copies of files from many folders into one folder.
- File explorer: when a moved folder leaves an empty one behind, you now get a message.
- File explorer: keys stopped working when you scrolled away while renaming.
- Windows 10: many buttons had no picture.

## 1.5.1 (December 2026)

- Setup no longer crashes on some first installs. It used to close without a word and install nothing.
- Setup, updates and uninstalling remove only the files of SearchMate. Your own files in the same folder stay.
- Setup waits while SearchMate copies or moves files.
- The update notification stays in the Windows notification list when Do Not Disturb is on.
- A typo in the settings file no longer resets your settings. The settings window tells you about it.
- Two windows that save a setting at the same moment both keep it.
- Adding a search folder no longer drops one on a drive that is not plugged in.
- Files with a dot or a space at the end of their name now get a message where Windows can't open them.

## 1.5.0 (December 2026)

SearchMate is rewritten in Rust, and it now comes with its own file explorer.

### Search window

- It opens with the same hotkey as before and reads your old search folders.
- New files show up in the results as soon as they are on the disk.
- The installer is 7 MB. It was 89 MB.
- You can start it with Windows from the tray menu.
- It looks for updates once a day. A Windows notification tells you when one is ready, and it installs only after you click.
- Your last searches are listed when the box is empty. You can clear them or turn this off in the settings.

**Apps.** Type the name of an app and press Enter to open it.

![Apps in the search window](assets/changelog/apps.png)

**Preview.** Press Ctrl+P to see the selected file next to the results.

![Preview in the search window](assets/changelog/search-preview.png)

### Settings and themes

- Change the hotkey, the folders to search, the text size and the place of the search window.
- Pick the light theme, the dark theme, or the same as Windows.
- Pick a color: gray, black, blue, purple, green or rose.
- Make the whole window see-through, only the top, or nothing.
- Open windows change as soon as you pick something.

![Settings](assets/changelog/settings.png)

![Light theme](assets/changelog/light.png)

### File explorer

- Tabs, two panes, and six view sizes.
- Folders that other apps open become tabs in the window you already have.
- Ctrl+Z also brings back files you moved to the Recycle Bin.
- It opens ZIP, 7z and RAR files. You pick between a new folder and the folder you are in. Files with a password do not open yet.
- Downloads shows the latest added first. Each folder remembers its own order.
- The folders on the left are in groups: pinned, folders, recent, drives and phones. Click a group name to fold it.
- Recent lists the last files and folders you opened.
- The Recycle Bin is pinned on the left. Drop files on it to delete them.
- The Recycle Bin opens inside the explorer. It shows where each file was and when you deleted it. You can restore files or empty the bin there.
- Right-click a folder on the left and pick "Change folder" to make it open another place.
- The right-click menu has bigger rows with icons.
- Rest the mouse on a button to see its name.
- The mouse wheel scrolls smoothly.
- Search in this folder, in the whole drive, or in the same files as the search window.
- Screen readers read out files, buttons and settings.
- You can make it the main one. Win+E and folders from other apps then open in it. You can switch back at any time. SearchMate then starts with Windows, because new Windows 11 versions need it running for Win+E.
- When it is the main one, folders that open in Windows File Explorer open here instead. Control Panel stays in Windows.

![The file explorer](assets/changelog/home.png)

**Right-click menu.** New file, duplicate, copy or move to a folder, open with, run as administrator, create a shortcut, set as wallpaper, and properties.

![Right-click menu](assets/changelog/menu.png)

**Command palette.** Press Ctrl+K and type a command or a folder name.

![Command palette](assets/changelog/palette.png)

**Search filters.** Type `type:pdf`, `size:>10mb` or `date:week` in the search box.

![Search filters](assets/changelog/filters.png)

**Search inside files.** Type `text:invoice` to look inside code, notes, PDFs and Office files.

![Search inside files](assets/changelog/inside-files.png)

**Preview.** Press Space to see PDF pages, play a video, or read code in color.

![Code preview](assets/changelog/code.png)
![PDF preview](assets/changelog/pdf.png)
![Video preview](assets/changelog/video.png)

**Disk space map.** See what fills a folder. Click a block to go into it.

![Disk space map](assets/changelog/space-map.png)

**Duplicate finder.** It lists files with the same contents. You pick which ones go to the Recycle Bin, and one copy always stays.

![Duplicate finder](assets/changelog/duplicates.png)

**Folder compare.** Open two panes and compare them. You can copy the missing files across. Files that exist on both sides are never replaced.

![Folder compare](assets/changelog/compare.png)

**Git marks and color tags.** New and changed files get a letter, and the branch name is at the bottom. Right-click a file to give it a color. Type `tag:red` to find it again.

![Git marks and color tags](assets/changelog/git-and-tags.png)

**Terminal and VS Code.** Ctrl+` opens a terminal in the folder. Ctrl+E opens VS Code.

**Phones and servers.** A phone on a USB cable shows up in the sidebar. For a server, type `sftp://user@host` in the address bar. It signs in with your SSH key. Passwords do not work yet. Deleting is off for both.
