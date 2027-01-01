# Building SearchMate

The app is in `searchmate-rs/`. The files in `src/`, and `package.json` in the main folder, belong to the old Electron version (1.4.4 and before). Only its `electron-builder` is still used, to make the installer.

## Version numbers

The version is written in one place: `version` in `searchmate-rs/Cargo.toml`. All programs read it from there, and the build script copies it into the installer.

- Raise the last number by one, for features too: 1.5.1 becomes 1.5.2.
- Raise the middle number only when the owner of the project says so.

The number in `Cargo.toml` is the version that is being worked on. The top entry in `CHANGELOG.md` has the same number and says "not released yet" until the release is out.

## Release steps

1. Run the tests: `cargo test --workspace` in `searchmate-rs`.
2. In `CHANGELOG.md`, replace "not released yet" with the month and year.
3. Commit and push.
4. Build the installer with the command below.
5. Make a GitHub release with the tag `v` plus the version, for example `v1.5.2`, and add the installer to it. Installed copies look for updates there once a day.
6. Send the same version to winget, see below.
7. Raise the version in `Cargo.toml` when work on the next one starts.

## Winget

The package is `ArashShalchian.SearchMate`. Its files are in [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs/tree/master/manifests/a/ArashShalchian/SearchMate), one folder for each version with three files in it.

1. Copy the three files of the newest version there. Do not write them from scratch. A bot compares them with the version before and reports every detail that is missing as "Inconsistencies detected". For 1.5.2 these were `ReleaseNotes`, `InstallerLocale` and `AppsAndFeaturesEntries`.
2. Change these values:
   - `PackageVersion` in all three files
   - `InstallerUrl`, `InstallerSha256` and `ReleaseDate`
   - `DisplayName` and `DisplayVersion` under `AppsAndFeaturesEntries`
   - `ReleaseNotes` and `ReleaseNotesUrl`
   - the descriptions and tags, if the app has new tools
3. Keep `ProductCode` as it is. It is the same for every version.
4. Get the hash from the installer that people download from the GitHub release: `winget hash <file>`.
5. Compare the new files with the old ones. Only the values above should be different, and no line should be gone.
6. Run `winget validate --manifest <folder>`.
7. Open one pull request with the title `New version: ArashShalchian.SearchMate version <version>`. Put only the three files in it, and tick only the boxes that are true.

Start the branch from the `master` of your own fork. If GitHub refuses the branch with a 404 error, it was probably started from Microsoft's newer `master`, which needs the `workflow` permission.

The checks take about 4 hours, and then a moderator has to approve the request. Every change to it starts the checks again, so change it only when something is wrong.

## Build

You need Rust, Node.js and Git Bash. Run `npm install` in the main folder once.

```bash
bash searchmate-rs/packaging/build.sh
```

The installer is then in `searchmate-rs/packaging/out/`.
