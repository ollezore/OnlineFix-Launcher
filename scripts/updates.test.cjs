// SPDX-License-Identifier: GPL-3.0-or-later
// node --test scripts/updates.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const fs = require("node:fs");
const source = fs.readFileSync(require.resolve("../ui/app.js"), "utf8");

function launcher(result) {
  const messages = [], calls = [];
  const context = {
    window: { __TAURI__: { event: { listen() {} }, core: {
      async invoke(cmd, args) {
        if (cmd === "library") return [];
        calls.push([cmd, args.manual]);
        if (result instanceof Error) throw result;
        if (typeof result === "function") return result(args.manual);
        return result;
      },
    } } },
    localStorage: { getItem() {} },
    IntersectionObserver: class {},
    document: { querySelector: () => ({ classList: { toggle() {} } }) },
    t: (s, args) => s.replace(/\{(\d+)\}/g, (_, i) => args[i]),
    record: msg => messages.push(msg),
    console: { warn() {} },
  };
  vm.runInNewContext(source.replace(/init\(\);\s*$/, "snack = record; globalThis.model = state;"), context);
  return { ...context, messages, calls };
}

test("manual checks distinguish complete, partial and missing results", async () => {
  for (const n of [0, 1, 2]) {
    const ids = ["a", "b"];
    const app = launcher({ total: 2, current: ids.slice(0, n), missing: ids.slice(n), updates: [] });
    await app.checkUpdates(true);
    assert.deepEqual(app.calls, [["check_updates", true]]);
    assert.equal(app.messages[0], n === 2 ? "Все игры обновлены до последней версии"
      : "Проверено игр: " + n + " из 2. Доступно обновлений игр: 0");
  }
});

test("manual errors clear old results and allow retry", async () => {
  const app = launcher(new Error("offline"));
  app.model.versions = { current: new Set(["a"]) };
  await app.checkUpdates(true);
  assert.equal(app.model.versions, null);
  assert.equal(app.model.checkingUpdates, false);
  assert.match(app.messages[0], /offline/);
});

test("clicks during a background check schedule one fresh manual check", async () => {
  const result = { total: 1, current: ["a"], missing: [], updates: [] };
  let finishBackground;
  const background = new Promise(resolve => { finishBackground = resolve; });
  const app = launcher(manual => manual ? result : background);
  const checking = app.checkUpdates();
  await app.checkUpdates(true);
  await app.checkUpdates(true);
  assert.deepEqual(app.calls, [["check_updates", false]]);
  finishBackground(result);
  await checking;
  assert.deepEqual(app.calls, [["check_updates", false], ["check_updates", true]]);
  assert.equal(app.messages.at(-1), "Все игры обновлены до последней версии");
  assert.equal(app.model.checkingUpdates, false);
});

test("automatic checks stay silent and prefix menu is Linux only", async () => {
  const app = launcher({ total: 1, current: [], missing: [], updates: [{ id: "a", kind: "game" }] });
  await app.checkUpdates();
  assert.deepEqual(app.calls, [["check_updates", false]]);
  assert.equal(app.messages.length, 0);
  for (const platform of ["linux", "windows"]) {
    app.model.system = { platform };
    assert.equal(app.gameMenu({}).some(i => i.label === "Префикс (drive_c)"), platform === "linux");
  }
});
