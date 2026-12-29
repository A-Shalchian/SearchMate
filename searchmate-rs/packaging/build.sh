#!/usr/bin/env bash
set -e
cd "$(dirname "$0")"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' ../Cargo.toml)
sed -i "s/\"version\": \".*\"/\"version\": \"$version\"/" package.json
(cd .. && cargo build --release -p searchmate -p searchmate-snap -p searchmate-tasks)
mkdir -p app
rm -f app/*.exe app/LICENSE.txt
cp ../target/release/searchmate.exe app/SearchMate.exe
cp ../target/release/searchmate-snap.exe app/SearchMateSnap.exe
cp ../target/release/searchmate-tasks.exe app/SearchMateTasks.exe
cp ../../LICENSE "app/SearchMate License.txt"
node ../../node_modules/electron-builder/cli.js --win nsis --x64 --prepackaged app --config builder.json --publish never
