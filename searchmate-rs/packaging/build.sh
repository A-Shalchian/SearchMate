#!/usr/bin/env bash
set -e
cd "$(dirname "$0")"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' ../Cargo.toml)
sed -i "s/\"version\": \".*\"/\"version\": \"$version\"/" package.json
(cd .. && cargo build --release -p searchmate-slint -p searchmate-explorer)
mkdir -p app
cp ../target/release/searchmate-slint.exe app/SearchMate.exe
cp ../target/release/searchmate-explorer.exe app/SearchMateExplorer.exe
cp ../../LICENSE app/LICENSE.txt
node ../../node_modules/electron-builder/cli.js --win nsis --x64 --prepackaged app --config builder.json --publish never
