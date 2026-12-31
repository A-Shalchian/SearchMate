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
6. Send the same version to winget.
7. Raise the version in `Cargo.toml` when work on the next one starts.

## Build

You need Rust, Node.js and Git Bash. Run `npm install` in the main folder once.

```bash
bash searchmate-rs/packaging/build.sh
```

The installer is then in `searchmate-rs/packaging/out/`.
