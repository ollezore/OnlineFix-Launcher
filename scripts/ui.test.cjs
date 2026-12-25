// Проверки ожидаемого поведения UI. Для запуска нужен Node.js.
// Вызовы Tauri имитируются, приложение, Steam и игры не запускаются.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const root = process.env.LAUNCHER_DIR || path.resolve(__dirname, '..');
const read = name => fs.readFileSync(path.join(root, 'ui', name), 'utf8');
const src = read('app.js');
assert.match(src, /init\(\);\s*$/);

function app(handlers = {}) {
  const calls = [], messages = [], nodes = new Map();
  const buttons = ['0','1'].map(r => ({dataset:{r}}));
  function querySelector(key) {
    if (!nodes.has(key)) nodes.set(key, {
      innerHTML: '', classList: {add(){}, remove(){}, toggle(){}},
      querySelector, querySelectorAll: q => q === '[data-r]' ? buttons : [],
      insertAdjacentHTML(where, html) { this.innerHTML += html; },
      showModal() { this.open = true; },
      close() { this.open = false; queueMicrotask(() => this.onclose?.()); },
    });
    return nodes.get(key);
  }
  const defaults = {
    library: () => [], running_games: () => [], library_save_error: () => null,
    system_status: () => ({steamRunning: false}),
    launch_game: () => {}, start_steam: () => {},
  };
  const context = {
    window: {__TAURI__: {event: {listen(){}}, core:{async invoke(cmd,args = {}) {
      calls.push(cmd);
      const handler = handlers[cmd] || defaults[cmd];
      if (!handler) throw new Error('Unexpected Tauri call ' + cmd);
      return handler(args);
    }}}},
    localStorage: {getItem(){},setItem(){}}, IntersectionObserver: class {},
    document: {querySelector, querySelectorAll: () => []},
    icon: () => '', hydrateIcons(){}, I18N:{locale:'ru-RU'},
    t: (s, args) => s.replace(/\{(\d+)\}/g, (_,i) => args[i]),
    record: msg => messages.push(msg),
    setTimeout(fn) { queueMicrotask(fn); }, clearTimeout(){},
  };
  vm.runInNewContext(src.replace(/init\(\);\s*$/, 'snack=record; globalThis.model=state;'), context);
  return {context, calls, messages, querySelector, buttons};
}
const turn = () => new Promise(resolve => setImmediate(resolve));

async function steam(choice, handlers) {
  const a = app(handlers);
  const playing = a.context.playGame({id:'demo', title:'Demo', spacewar:true});
  await turn();
  const dialog = a.querySelector('#dialog');
  assert.equal(dialog.open,true);
  if (choice === 'close') dialog.onclick({target:dialog});
  else a.buttons[choice].onclick();
  await playing;
  return a;
}

test('Контроль. Явный выбор игры без Steam запускает игру', async () => {
  const {calls} = await steam(0);
  assert.ok(calls.includes('launch_game'));
  assert.ok(!calls.includes('start_steam'));
});
test('Закрытие диалога Steam должно отменять запуск', async () => {
  const {calls} = await steam('close');
  assert.ok(!calls.includes('launch_game'), calls.join(' → '));
});
test('При ошибке открытия Steam игра должна ждать решения пользователя', async () => {
  const {calls, messages} = await steam(1,{start_steam(){throw Error('Steam unavailable');}});
  assert.ok(!calls.includes('launch_game'), messages.join(' → '));
});

function row(download) {
  const {context} = app();
  if (download) context.model.downloads.demo = download;
  const {html} = context.downloadRow({id:'demo',title:'Demo',lastError: download?.error || (download ? null : 'offline')});
  return html.match(/<button[^>]*data-dl="(pause|resume)"[^>]*>/)?.[0] || '';
}
test('Контроль. Сбой до создания задачи даёт кнопку повтора', () => {
  assert.match(row(null), /data-dl="resume".*Повторить/);
});
test('Сбой уже созданной задачи должен давать повтор', () => {
  assert.match(row({state:'error',error:'disk full',totalBytes:100,progressBytes:40}), /data-dl="resume".*Повторить/);
});
test('Поиск метаданных без активной задачи не должен предлагать рабочую кнопку паузы', () => {
  const button = row({state:'metadata', waitingSecs:1, totalBytes:0, progressBytes:0});
  assert.ok(!button.includes('data-dl="pause"') || button.includes('disabled'), button);
});

test('Два изменения до ответа сервера должны сохраниться вместе', async () => {
  let last;
  const {context} = app({async save_settings({settings}) {await turn(); last = settings;}});
  context.model.settings = {autoUpdate:false, downloadLimitMbps:0};
  await Promise.all([context.saveSettings({autoUpdate:true}), context.saveSettings({downloadLimitMbps:8})]);
  assert.deepEqual({...last}, {autoUpdate:true, downloadLimitMbps:8});
});

test('После ошибки переключения на Online-Fix поиск не должен возвращать карточки FreeTP', async () => {
  const {context:c,querySelector} = app({get_catalog(){throw Error('offline');}});
  c.model.catalog = c.groupCatalog([{title:'Demo FreeTP', release:'v1', source:'freetp'}]);
  c.model.catalogs.freetp = c.model.catalog;
  c.switchCatalog('onlinefix');
  await turn();
  assert.equal(c.model.cat,'onlinefix');
  c.model.query = 'demo';
  c.applyFilter();
  assert.doesNotMatch(querySelector('#catalog-grid').innerHTML, /Demo FreeTP/);
});

test('В английском интерфейсе кнопка копирования ошибки должна быть переведена', () => {
  const ctx = {window:{}, localStorage:{getItem: () => 'en'}};
  vm.runInNewContext(read('locales/en.js'),ctx);
  vm.runInNewContext(read('i18n.js').replace('I18N.start();','globalThis.translate=t;'),ctx);
  assert.doesNotMatch(ctx.translate('Скопировать ошибку'), /[а-яё]/i);
});


test('Поиск сочетается с фильтрами избранного, установок, обновлений и ошибок', () => {
  const {context:c} = app();
  const g = {id:'x',title:'My Sample', release:'Build 2',status:'installed',favorite:true,installKind:2};
  c.model.libraryQuery = 'sample 2';
  for (const filter of ['favorite','installed','all']) {
    c.model.libraryFilter = filter;
    assert.ok(c.libraryMatches(g));
  }
  c.model.libraryFilter='updates';
  assert.ok(!c.libraryMatches(g));
  c.model.updates.set(g.id,{kind:'game'});
  assert.ok(c.libraryMatches(g));
  c.model.libraryFilter='attention';
  assert.ok(!c.libraryMatches(g));
  assert.ok(c.libraryMatches({...g,lastError:'offline'}));
  c.model.libraryQuery='other';
  assert.ok(!c.libraryMatches({...g,status:'needsExe'}));
  assert.equal(c.gameCount(1),'1 игра');
  assert.equal(c.gameCount(22),'22 игры');
  assert.equal(c.gameCount(12),'12 игр');
});

test('После отката та же раздача не ставится снова без запроса', async () => {
  const g = {id:'a', title:'Demo', status:'installed', skippedUpdate:'release-2'};
  const entry = {magnet:'release-2'};
  const {calls,context:c} = app({
    check_updates: () => ({total:1,updates:[{id:g.id, kind:'game',entry}],current:[],missing:[]}),
    library: () => [g],
    start_game_update: () => {},
  });
  c.model.settings={autoUpdate:true};
  await c.checkUpdates(false,true);
  assert.equal(calls.includes('start_game_update'), false);
  assert.equal(c.model.updates.has('a'), true);
  entry.magnet = 'release-3';
  await c.checkUpdates(false,true);
  assert.equal(calls.filter(cmd => cmd === 'start_game_update').length,1);
});

test('Очередь допускает паузу, остановленная задача предлагает продолжение', () => {
  assert.match(row({state:'queued'}), /data-dl="pause"/);
  assert.match(row({state:'paused',progressBytes:11,totalBytes:22}),/data-dl="resume".*Продолжить/);
});

test('В параметрах Windows нет Linux-полей и запросов к менеджеру Proton', async () => {
  const {context:c,querySelector,calls} = app();
  c.model.system={platform:'windows'};
  await c.gameSettings({id:'demo', title:'Demo'});
  assert.doesNotMatch(querySelector('#dialog').innerHTML, /gs-proton|gs-dll|Префикс/);
  assert.ok(!calls.includes('list_protons'));
});

test('Новые команды и подсказки переведены во всех словарях', () => {
  const keys = ['Автообновление игр','Автообновление: «{0}»','Скопировать ошибку','Поиск в библиотеке','Избранное','Копия сохранений',
    'Только скачать','Сохранить префикс Proton','Вернуть предыдущую версию',
    'Отменить обновление','В очереди','Одновременные загрузки','Экспорт библиотеки'];
  for (const lang of ['uk','en','de','pl','es']) {
    const ctx = {window:{}};
    vm.runInNewContext(read('locales/' + lang + '.js'),ctx);
    for (const key of keys) assert.ok(ctx.window.LINFIX_LOCALES[lang][key],lang+' / '+key);
  }
});

test('Локальный каталог помечен датой сохранения, полученный по сети — без пометки', () => {
  const {context, querySelector} = app();
  const meta = {origin:'FreeTP', newest:'2026-12-10', cachedAt:1767225600};
  context.model.cat = 'freetp';
  context.setCatalog('freetp', [], meta);
  context.renderTabs();
  assert.match(querySelector('#catalog-meta').innerHTML, /Из кэша от .*202[56]/);
  context.setCatalog('freetp', [], {...meta, cachedAt:null});
  context.renderTabs();
  assert.doesNotMatch(querySelector('#catalog-meta').innerHTML, /Из кэша/);
});

test('Отказ в запуске установщика оставляет файлы и не вызывает выбор EXE', async () => {
  const {context, calls, messages} = app({
    dir_info: () => ({freeBytes:null}), install_game: () => 'cancelled',
  });
  await context.installGame({id:'demo', dir:'demo'});
  assert.ok(calls.includes('install_game'));
  assert.ok(calls.includes('library'));
  assert.ok(!calls.includes('find_executables'));
  assert.ok(messages.includes('Файлы сохранены'));
});

test('Отмена обновления выполняет откат только после подтверждения и не удаляет игру', async () => {
  const {context, calls, buttons} = app({rollback_game: () => {}, downloads: () => []});
  const g = {id:'demo', updateFrom:'v1', previous:{release:'v1'}, status:'downloading'};
  const cancel = context.gameMenu(g).find(action => action.label === 'Отменить обновление');
  context.model.updates.set(g.id, {kind:'game'});
  const rejected = cancel.run();
  buttons[0].onclick();
  await rejected;
  assert.ok(!calls.includes('rollback_game'));
  assert.ok(context.model.updates.has(g.id));
  const accepted = cancel.run();
  buttons[1].onclick();
  await accepted;
  assert.equal(calls.filter(cmd => cmd === 'rollback_game').length, 1);
  assert.ok(!calls.includes('remove_game'));
  assert.ok(!context.model.updates.has(g.id));
});

test('Повтор записи библиотеки снимает предупреждение только после успеха', async () => {
  const tries = [];
  const {context, querySelector} = app({
    library_save_error: ({retry}) => {
      tries.push(retry);
      return tries.length < 3 ? 'library.json: disk full' : null;
    },
  });
  await context.showSaveError(false);
  assert.match(querySelector('#save-error-text').textContent, /library\.json/);
  await context.showSaveError(true);
  assert.match(querySelector('#save-error-text').textContent, /disk full/);
  await context.showSaveError(true);
  assert.equal(querySelector('#save-error-text').textContent, '');
  assert.deepEqual(tries, [false,true,true]);
});

test('Удаление в Linux показывает обе папки и позволяет сохранить префикс', async () => {
  let args;
  const {context, querySelector} = app({remove_game: data => { args = data; }});
  context.model.system = {platform:'linux'};
  await context.removeGame({id:'demo',title:'Demo',dir:'/games/demo',prefixDir:'/prefixes/demo'});
  const html = querySelector('#dialog').innerHTML;
  assert.match(html, /\/games\/demo/);
  assert.match(html, /\/prefixes\/demo/);
  assert.match(html, /id="rm-keep"[^>]*checked disabled/);
  assert.doesNotMatch(html, /id="rm-files"[^>]*checked/);
  const files = querySelector('#rm-files');
  files.checked = true;
  files.onchange({target:files});
  const keep = querySelector('#rm-keep');
  assert.equal(keep.disabled, false);
  keep.checked = true;
  await querySelector('#rm-ok').onclick();
  assert.equal(args.deleteFiles, true);
  assert.equal(args.keepPrefix, true);
});
