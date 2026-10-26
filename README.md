[![Build Status](https://github.com/ceifa/steamworks.js/actions/workflows/publish.yml/badge.svg)](https://github.com/ceifa/steamworks.js/actions/workflows/publish.yml)
[![npm](https://img.shields.io/npm/v/steamworks.js.svg)](https://npmjs.com/package/steamworks.js)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)
[![Chat](https://img.shields.io/discord/663831597690257431?label=chat&logo=discord)](https://discord.gg/H6B7UE7fMY)

# Steamworks.js

A modern implementation of the Steamworks SDK for HTML/JS and NodeJS based applications.

## Setter fork

This fork keeps the upstream 0.4.0 SDK and dependency versions, adds bounded
`localplayer.getAvatar()`, and supplies `client.leaderboard` for explicit
leaderboard and persona reads. Releases contain Windows x64, Linux x64,
macOS x64 and macOS arm64 binaries. They are published as attested GitHub
release tarballs, without an npm publication.

The existing `steamworks-rs` revision is retained in `vendor/steamworks-rs`.
`SETTER_PROVENANCE.json` records its source revision. The local patch registers
checked call results with the existing dispatcher; it does not start a second
callback poller. SDK files and dependency versions remain unchanged.

The generated `client.d.ts` is the API contract. Leaderboard uploads use
KeepBest and accept at most 64 signed 32-bit details. Applications own durable
consent and Steam's ten-uploads-per-ten-minutes quota. Dropping an upload Promise
does not authorise another native upload before its callback or confirmed SDK
teardown. Reinitialisation is refused while any client or interface accessor
still borrows the current SDK; the existing session remains usable and the
caller may retry once those users finish. Global and around-user requests are bounded to the requested page;
Friends permits at most 4,096 rows. Returned places are Steam's global ranks.
Persona requests ask for names only. An unavailable name stays unavailable until
Steam supplies it.

## Why

I used [greenworks](https://github.com/greenheartgames/greenworks) for a long time and it's great, but I gave up for the following reasons.

* It's not being maintained anymore.
* It's not up to date.
* It's not context-aware.
* You have to build the binaries by yourself.
* Don't have typescript definitions.
* The API it's not trustful.
* The API implement callbacks instead of return flags or promises.
* I hate C++.

## API

```js
const steamworks = require('steamworks.js')

// You can pass an appId, or don't pass anything and use a steam_appid.txt file
const client = steamworks.init(480)

// Print Steam username
console.log(client.localplayer.getName())

// Tries to activate an achievement
if (client.achievement.activate('ACHIEVEMENT')) {
    // ...
}
```

You can refer to the [declarations file](https://github.com/LarsCowe/steamworks.js/blob/v0.4.0-setter.3/client.d.ts) to check the API support and get more detailed documentation of each function.

## Installation

Use the attested tarball from this fork's GitHub release. Check `SHA256SUMS` and
the tag-bound provenance using the command below, then install the verified file:

```sh
npm install ./steamworks.js-0.4.0-setter.3.tgz
```

The npm package named `steamworks.js` is upstream and does not contain these fork
extensions.

### Electron

Load and initialise the native module in Electron's main process. Keep every
renderer sandboxed with `contextIsolation: true`, `nodeIntegration: false` and
`sandbox: true`. A preload may expose narrow application operations through
`contextBridge`; validate the sender and arguments in main. Never expose the
native client, raw IPC or arbitrary score submission to renderer content.
See [Electron's security guidance](https://www.electronjs.org/docs/latest/tutorial/security).

To make the steam overlay working, call the `electronEnableSteamOverlay` on the end of your `main.js` file:

```js
require('steamworks.js').electronEnableSteamOverlay()
```

For the production build, copy the relevant distro files from `sdk/redistributable_bin/{YOUR_DISTRO}` into the root of your build. If you are using electron-forge, look for [#75](https://github.com/ceifa/steamworks.js/issues/75).


## How to build

> You **only** need to build if you are going to change something on steamworks.js code, if you are looking to just consume the library or use it in your game, refer to the [installation section](#installation).

Make sure you have the latest [node.js](https://nodejs.org/en/), [Rust](https://www.rust-lang.org/tools/install) and [Clang](https://rust-lang.github.io/rust-bindgen/requirements.html). Actual SDK calls need [Steam](https://store.steampowered.com/about/) installed and running; compilation and the test-only FFI suite do not initialise Steam.

Install dependencies with `npm install` and then run `npm run build:debug` to build the library.

Run the native boundary suite with the existing pinned NAPI symbol loader:

```sh
cargo test --locked --lib --features napi/dyn-symbols leaderboard_native_tests
```

The test executable replaces the Steam C ABI and exercises production callback
registration, dispatch and extraction. It does not start Steam or require an
account. The standalone Rust host reports missing Node-API symbols that would be
provided by Node when loading the release addon; these diagnostics are separate
from the native test result.

The existing `Setter build` workflow builds all four supported targets. A
`v*-setter.*` tag publishes one tarball and `SHA256SUMS`, with GitHub build
provenance. Verify both the checksum and the release tag's provenance before
vendoring the artifact:

```sh
gh attestation verify <tarball> --repo LarsCowe/steamworks.js \
  --signer-workflow LarsCowe/steamworks.js/.github/workflows/setter-build.yml \
  --source-ref refs/tags/<tag>
```

### Testing Electron

Go to the [test/electron](./test/electron) directory. There, you can run `npm install` and then `npm start` to run the Electron app.

Click "activate overlay" to test the overlay.
