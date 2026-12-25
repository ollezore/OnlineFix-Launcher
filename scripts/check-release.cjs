// SPDX-License-Identifier: GPL-3.0-or-later
// Check public metadata only. Signing credentials belong to the release step.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const config = require("../src-tauri/tauri.conf.json");
const pkg = require("../package.json");
const lock = require("../package-lock.json");
const manifest = fs.readFileSync(require.resolve("../src-tauri/Cargo.toml"), "utf8");
const cargoLock = fs.readFileSync(require.resolve("../src-tauri/Cargo.lock"), "utf8");
const arch = fs.readFileSync(require.resolve("../packaging/arch/PKGBUILD"), "utf8");
assert.equal(config.version, pkg.version);
assert.equal(lock.packages[""].version, pkg.version);
assert.equal(cargoLock.match(/^name = "onlinefix-launcher"\r?\nversion = "([^"]+)"/m)?.[1], pkg.version);
assert.equal(arch.match(/^pkgver=(\S+)/m)?.[1], pkg.version);
assert.equal(lock.version, pkg.version);
assert.equal(manifest.match(/^version = "([^"]+)"/m)[1], pkg.version);
if (process.env.GITHUB_REF_TYPE === "tag") assert.equal(process.env.GITHUB_REF_NAME, "v" + pkg.version);
assert.equal(config.bundle.createUpdaterArtifacts, true);
assert.ok(config.plugins.updater.pubkey.trim());
assert.equal(config.plugins.updater.dangerousInsecureTransportProtocol ?? false, false);
assert.ok(config.plugins.updater.endpoints.length && config.plugins.updater.endpoints.every(url => new URL(url).protocol === "https:"));
console.log("Release metadata OK", pkg.version);
