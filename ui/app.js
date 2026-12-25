// OnlineFix-Launcher UI — SPDX-License-Identifier: GPL-3.0-or-later
"use strict";

const T = window.__TAURI__;
const invoke = T ? T.core.invoke : mockInvoke;
const listen = T ? T.event.listen : () => {};
// Репозиторий на GitHub (страница релизов и ошибок). Тот же адрес — в tauri.conf.json → plugins.updater.
const REPO_URL = "https://github.com/ollezore/OnlineFix-Launcher";

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

const state = {
  view: "catalog",
  catalog: [],      // сгруппированные по названию игры
  filtered: [],
  shown: 0,
  filter: "all",
  sort: localStorage.getItem("catalogSort") || "popular",
  cat: localStorage.getItem("catalogTab") || "freetp",  // вкладка каталога: freetp | onlinefix
  catalogs: {},     // сгруппированные каталоги по вкладкам
  catMeta: {},      // { origin, newest } по вкладкам
  updates: new Map(), // id игры → { kind: "game" | "fix", entry, fixTitle }
  // Итог последней проверки версий: null — ещё не проверяли.
  versions: null, // { current: Set<id>, missing: Set<id>, at: ms, error }
  checkingUpdates: false,
  manualUpdateQueued: false,
  popular: null,    // Map: id статьи FreeTP → место в рейтинге посещаемости
  query: "",
  library: [],
  libraryQuery: "",
  libraryFilter: "all",
  downloads: {},
  running: new Set(),
  settings: null,
  system: null,
};

// ───────────── Утилиты ─────────────

function hue(str) {
  let h = 0;
  for (const c of str) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return h % 360;
}
function coverHTML(title, tag = "", article = "") {
  const h = hue(title);
  const initials = title.replace(/[^\p{L}\p{N} ]/gu, "").split(/\s+/).filter(Boolean).slice(0, 2).map((w) => w[0]).join("").toUpperCase() || "?";
  const cached = coverCache.get(title);
  const img = cached ? `<img src="${esc(cached)}" alt="">` : "";
  return `<div class="cover" data-title="${esc(title)}" data-article="${esc(article || "")}" style="background: linear-gradient(135deg, hsl(${h} 45% 38%), hsl(${(h + 50) % 360} 55% 22%))">${esc(initials)}${img}${tag}</div>`;
}

// ───────────── Обложки (Steam) — грузятся лениво, по мере прокрутки ─────────────

const coverCache = new Map();   // title -> url | null
const coverQueue = [];
let coverActive = 0;
const coverObserver = new IntersectionObserver((entries) => {
  for (const e of entries) {
    if (!e.isIntersecting) continue;
    coverObserver.unobserve(e.target);
    requestCover(e.target);
  }
}, { rootMargin: "300px" });

function observeCovers(root = document) {
  $$(".cover[data-title]:not([data-cover-done])", root).forEach((el) => {
    el.dataset.coverDone = "1";
    if (!coverCache.has(el.dataset.title)) coverObserver.observe(el);
  });
}
function requestCover(el) {
  coverQueue.push(el);
  pumpCovers();
}
function pumpCovers() {
  while (coverActive < 4 && coverQueue.length) {
    const el = coverQueue.shift();
    const title = el.dataset.title;
    if (coverCache.has(title)) { applyCover(title); continue; }
    coverActive++;
    invoke("cover", { title, article: el.dataset.article || null })
      .then((url) => { coverCache.set(title, url || null); applyCover(title); })
      // Сетевая ошибка или лимит Steam — пробуем ещё раз позже (до 3 раз).
      .catch(() => {
        const n = +(el.dataset.coverTries || 0) + 1;
        el.dataset.coverTries = n;
        if (n < 3) setTimeout(() => requestCover(el), 4000 * n);
      })
      .finally(() => { coverActive--; pumpCovers(); });
  }
}
function applyCover(title) {
  const url = coverCache.get(title);
  if (!url) return;
  $$(".cover[data-title]").forEach((el) => {
    if (el.dataset.title !== title || el.querySelector("img")) return;
    const img = new Image();
    img.alt = "";
    img.onload = () => el.insertBefore(img, el.querySelector(".tag"));
    img.src = url;
  });
}
function gameCount(n) {
  const form = new Intl.PluralRules(I18N.locale).select(n);
  return t(form === "one" ? "{0} игра" : form === "few" ? "{0} игры" : "{0} игр", [n]);
}

function fmtBytes(b) {
  if (!b) return `0 ${t("Б")}`;
  const u = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
  const i = Math.min(u.length - 1, Math.floor(Math.log(b) / Math.log(1024)));
  return `${(b / 1024 ** i).toLocaleString(I18N.locale, { maximumFractionDigits: i > 1 ? 1 : 0 })} ${t(u[i])}`;
}
function fmtTime(s) {
  if (s == null) return "—";
  if (s < 60) return t("{0} с", [s]);
  if (s < 3600) return t("{0} мин", [Math.floor(s / 60)]);
  return t("{0} ч {1} мин", [Math.floor(s / 3600), Math.floor((s % 3600) / 60)]);
}
function fmtDate(iso) {
  const d = new Date(iso);
  return isNaN(d) ? "" : d.toLocaleDateString(I18N.locale, { day: "numeric", month: "short", year: "numeric" });
}
// «5.72 GB» → байты (для сортировки по размеру).
function sizeBytes(s) {
  const m = /([\d.,]+)\s*([KMGTКМГТ]?)[BБ]/i.exec(s || "");
  if (!m) return 0;
  const pow = { "": 0, K: 1, "К": 1, M: 2, "М": 2, G: 3, "Г": 3, T: 4, "Т": 4 }[m[2].toUpperCase()] ?? 0;
  return parseFloat(m[1].replace(",", ".")) * 1024 ** pow;
}

const articleId = (url) => { const m = /\/po-seti\/(\d+)-/.exec(url || ""); return m ? +m[1] : null; };

// Рейтинг FreeTP по посещаемости → место каждой игры каталога (1, 2, 3…).
async function loadPopular(refresh = false) {
  try {
    const ids = await invoke("popular", { refresh });
    state.popular = new Map(ids.map((id, i) => [id, i]));
  } catch (e) {
    state.popular = new Map();
    if (state.sort === "popular" || state.filter === "top") snack(`Не удалось загрузить рейтинг популярности: ${e}`);
  }
  rankCatalog();
  applyFilter();
}

const normTitle = (t) => (t || "").toLowerCase().replace(/[^\p{L}\p{N}]/gu, "");

function rankCatalog() {
  const pos = state.popular || new Map();
  // Место по названию — из каталога FreeTP (у Online-Fix нет ссылок на статьи).
  const byTitle = new Map();
  if (state.cat !== "freetp" && state.catalogs.freetp) {
    for (const g of state.catalogs.freetp)
      for (const v of g.versions) {
        const p = pos.get(articleId(v.articleUrl));
        const k = normTitle(g.title);
        if (p !== undefined && !(byTitle.get(k) <= p)) byTitle.set(k, p);
      }
  }
  const ranked = [];
  for (const g of state.catalog) {
    g.rank = null;
    let best = Infinity;
    for (const v of g.versions) {
      const p = pos.get(articleId(v.articleUrl));
      if (p !== undefined && p < best) best = p;
    }
    const pt = byTitle.get(normTitle(g.title));
    if (pt !== undefined && pt < best) best = pt;
    g.pop = best;
    if (best !== Infinity) ranked.push(g);
  }
  ranked.sort((a, b) => a.pop - b.pop).forEach((g, i) => (g.rank = i + 1));
}

function kindTag(kind) {
  if (kind === 2) return `<span class="tag ok">Фикс в раздаче</span>`;
  if (kind === 1) return `<span class="tag">Фикс отдельно</span>`;
  return "";
}

// ───────────── Snackbar / диалоги / меню ─────────────

let snackTimer;
function snack(msg, action, onAction) {
  const el = $("#snackbar");
  $(".msg", el).textContent = msg;
  const btn = $("button", el);
  btn.classList.toggle("hidden", !action);
  btn.textContent = action || "";
  btn.onclick = () => { el.classList.remove("show"); onAction && onAction(); };
  el.classList.add("show");
  clearTimeout(snackTimer);
  snackTimer = setTimeout(() => el.classList.remove("show"), action ? 8000 : 4000);
}
const fail = (e) => {
  const message = t(e instanceof Error ? e.message : String(e));
  snack(message, "Подробнее", () => openDialog(`
    <h2 class="headline-s">Не удалось выполнить действие</h2>
    <pre class="error-detail">${esc(message)}</pre>
    <div class="dlg-actions"><button class="btn text" data-close>Закрыть</button>
      <button class="btn tonal" id="copy-error">Скопировать ошибку</button></div>`, (dlg) => {
    $("#copy-error", dlg).onclick = async () => {
      try { await navigator.clipboard.writeText(message); snack("Ошибка скопирована"); }
      catch { snack("Не удалось скопировать: выделите текст ошибки вручную"); }
    };
  }));
  clearTimeout(snackTimer); // Ошибка остаётся до следующего уведомления.
};

function openDialog(html, onMount) {
  const dlg = $("#dialog");
  dlg.innerHTML = `<div class="dlg">${html}</div>`;
  hydrateIcons(dlg);
  dlg.onclick = (e) => { if (e.target === dlg) dlg.close(); };
  $$("[data-close]", dlg).forEach((b) => (b.onclick = () => dlg.close()));
  onMount && onMount(dlg);
  if (!dlg.open) dlg.showModal();
  return dlg;
}
const closeDialog = () => $("#dialog").close();

function confirmDialog({ icon: ic = "warning", title, text, ok = "OK", cancel = "Отмена", danger = false }) {
  return new Promise((resolve) => {
    openDialog(`
      <span class="dlg-icon">${icon(ic)}</span>
      <h2 class="headline-s" style="text-align:center">${esc(title)}</h2>
      <div class="body-m muted">${text}</div>
      <div class="dlg-actions">
        <button class="btn text" data-r="0">${esc(cancel)}</button>
        <button class="btn ${danger ? "error" : "filled"}" data-r="1">${esc(ok)}</button>
      </div>`, (dlg) => {
      $$("[data-r]", dlg).forEach((b) => (b.onclick = () => { dlg.close(); resolve(b.dataset.r === "1"); }));
      dlg.onclose = () => resolve(null);
    });
  });
}

let menuOnClose = null;
function showMenu(anchor, items, onClose, opts = {}) {
  closeMenu();
  menuOnClose = onClose || null;
  const m = document.createElement("div");
  m.className = "menu";
  m.innerHTML = items.map((it, i) => it === "-" ? "<hr>" : `<button class="sl ${it.danger ? "danger" : ""} ${it.selected ? "selected" : ""}" data-i="${i}">${icon(it.icon)}${esc(it.label)}</button>`).join("");
  document.body.appendChild(m);
  const r = anchor.getBoundingClientRect();
  if (opts.matchWidth) m.style.minWidth = `${r.width}px`;
  const mh = m.offsetHeight, mw = m.offsetWidth;
  m.style.top = `${Math.max(8, Math.min(r.bottom + 4, innerHeight - mh - 8))}px`;
  m.style.left = opts.matchWidth
    ? `${Math.max(8, Math.min(r.left, innerWidth - mw - 8))}px`
    : `${Math.min(r.right - mw, innerWidth - mw - 8)}px`;
  // Внутри открытого <dialog> меню должно быть поверх него (top layer).
  const host = anchor.closest("dialog[open]");
  if (host) host.appendChild(m);
  m.onclick = (e) => {
    const b = e.target.closest("button[data-i]");
    if (b) { closeMenu(); items[+b.dataset.i].run(); }
  };
  setTimeout(() => document.addEventListener("click", closeMenu, { once: true }), 0);
}
// Выпадающий список в стиле MD3 вместо нативного <select> (его попап рисует
// система своими цветами — на Linux GTK он не в теме приложения).
function mdSelect(sel) {
  sel.classList.add("md-native");
  let btn = sel.nextElementSibling;
  if (!btn || !btn.classList.contains("md-select")) {
    btn = document.createElement("button");
    btn.type = "button";
    btn.className = "md-select";
    btn.innerHTML = `<span class="v"></span>${icon("drop")}`;
    sel.after(btn);
    btn.onclick = (e) => {
      e.stopPropagation();
      btn.classList.add("open");
      showMenu(btn, [...sel.options].map((o, i) => ({
        icon: i === sel.selectedIndex ? "check" : "blank",
        label: o.text,
        selected: i === sel.selectedIndex,
        run: () => { sel.selectedIndex = i; sync(); sel.dispatchEvent(new Event("change")); },
      })), () => btn.classList.remove("open"), { matchWidth: true });
    };
  }
  const sync = () => { $(".v", btn).textContent = sel.options[sel.selectedIndex]?.text || ""; };
  sync();
  btn.disabled = sel.disabled || !sel.options.length;
}

function closeMenu() {
  $$(".menu").forEach((m) => m.remove());
  if (menuOnClose) { const f = menuOnClose; menuOnClose = null; f(); }
}

// ───────────── Навигация ─────────────

function go(view) {
  state.view = view;
  $$(".rail-item").forEach((b) => b.classList.toggle("active", b.dataset.view === view));
  $$(".view").forEach((v) => v.classList.toggle("active", v.id === `view-${view}`));
  if (view === "library") renderLibrary();
  if (view === "downloads") renderDownloads();
  if (view === "settings") renderSettings();
}

// ───────────── Каталог ─────────────

const CATALOGS = {
  freetp: { name: "FreeTP", search: "Поиск по играм FreeTP", loading: "Загружаю базу FreeTP…" },
  onlinefix: { name: "Online-Fix", search: "Поиск по играм Online-Fix", loading: "Загружаю базу Online-Fix… (первый раз до 30 секунд)" },
};

function groupCatalog(entries) {
  const map = new Map();
  for (const e of entries) {
    const key = e.title.trim().toLowerCase();
    if (!map.has(key)) map.set(key, { title: e.title, versions: [] });
    map.get(key).versions.push(e);
  }
  return [...map.values()].map((g) => {
    g.versions.sort((a, b) => (b.uploadDate || "").localeCompare(a.uploadDate || ""));
    g.latest = g.versions[0];
    g.search = (g.title + " " + g.versions.map((v) => v.release).join(" ")).toLowerCase();
    return g;
  });
}

const catalogRequests = new Map();
async function fetchCatalog(cat, refresh) {
  const request = Symbol(cat);
  catalogRequests.set(cat, request);
  const resp = await invoke("get_catalog", { refresh, catalog: cat });
  if (catalogRequests.get(cat) !== request) return null;
  setCatalog(cat, resp.entries, { origin: resp.origin, newest: resp.newest, cachedAt: resp.cachedAt });
  // Новинки с сайта догружаются в фоне: первый раз это около минуты.
  if (cat === "freetp") addFresh(resp, refresh, request);
  return state.catalogs[cat];
}

function setCatalog(cat, entries, meta) {
  state.catalogs[cat] = groupCatalog(entries);
  state.catMeta[cat] = meta;
  const badge = $(`#tab-count-${cat}`);
  if (badge) badge.textContent = state.catalogs[cat].length;
}

async function addFresh(resp, refresh, request) {
  try {
    const extra = await invoke("fresh_catalog", { refresh });
    if (!extra?.length || catalogRequests.get("freetp") !== request) return;
    const newest = extra.reduce((m, e) => (e.uploadDate > m ? e.uploadDate : m), resp.newest);
    setCatalog("freetp", [...resp.entries, ...extra], { origin: `${resp.origin} + freetp.org`, newest, cachedAt: resp.cachedAt });
    if (state.cat !== "freetp") return;
    state.catalog = state.catalogs.freetp;
    renderTabs();
    rankCatalog();
    applyFilter();
  } catch (e) {
    snack(t("Не удалось загрузить новинки с FreeTP: {0}", [e]));
  }
}

let activeCatalogLoad = 0;
async function loadCatalog(refresh = false) {
  const generation = ++activeCatalogLoad;
  state.catalogError = null;
  const cat = state.cat;
  renderTabs();
  $("#catalog-grid").innerHTML = "";
  if (refresh || !state.catalogs[cat]) {
    $("#catalog-loading").classList.remove("hidden");
    $("#catalog-loading .body-l").textContent = CATALOGS[cat].loading;
  }
  try {
    const list = refresh || !state.catalogs[cat] ? await fetchCatalog(cat, refresh) : state.catalogs[cat];
    if (!list || generation !== activeCatalogLoad || cat !== state.cat) return;
    state.catalog = list;
    renderTabs();
    rankCatalog();
    applyFilter();
    if (!state.popular) loadPopular();
    // Для «популярных» в Online-Fix нужен рейтинг FreeTP (сопоставляем по названию).
    if (cat === "onlinefix" && !state.catalogs.freetp) fetchCatalog("freetp", false).then(() => { rankCatalog(); applyFilter(); }).catch(() => {});
  } catch (e) {
    if (cat === state.cat && generation === activeCatalogLoad) {
      state.catalogError = String(e);
      applyFilter();
    }
  } finally {
    if (cat === state.cat && generation === activeCatalogLoad) $("#catalog-loading").classList.add("hidden");
  }
}

function renderTabs() {
  const cat = state.cat;
  $$("#catalog-tabs .tab").forEach((t) => {
    const on = t.dataset.catalog === cat;
    t.classList.toggle("active", on);
    t.setAttribute("aria-selected", on);
  });
  $$(".freetp-only").forEach((c) => c.classList.toggle("hidden", cat !== "freetp"));
  $("#search").placeholder = t(CATALOGS[cat].search);
  const m = state.catMeta[cat];
  const cached = m?.cachedAt
    ? " · " + t("Из кэша от {0}", [new Date(m.cachedAt * 1000).toLocaleString(I18N.locale)])
    : "";
  const detail = m && t("База {0}: {1} · последняя раздача {2}", [CATALOGS[cat].name, m.origin, fmtDate(m.newest)]);
  $("#catalog-meta").innerHTML = m ? icon("info") + "<span>" + esc(detail + cached) + "</span>" : "";
}

function switchCatalog(cat) {
  if (cat === state.cat) return;
  state.cat = cat;
  state.catalog = state.catalogs[cat] || [];
  state.filtered = [];
  state.shown = 0;
  $("#catalog-count").textContent = "";
  localStorage.setItem("catalogTab", cat);
  if (cat !== "freetp" && (state.filter === "ready" || state.filter === "addon")) {
    state.filter = "all";
    $$("#catalog-chips .chip").forEach((x) => x.classList.toggle("selected", x.dataset.filter === "all"));
  }
  $("#catalog-content").scrollTop = 0;
  loadCatalog(false);
}

function applyFilter() {
  if (state.catalogError && !state.catalog.length) {
    $("#catalog-grid").innerHTML = `<div class="empty" style="grid-column:1/-1"><span class="body-l">${esc(state.catalogError)}</span><button class="btn tonal" data-retry>Повторить</button></div>`;
    return;
  }
  const q = state.query.trim().toLowerCase();
  const monthAgo = new Date(Date.now() - 45 * 864e5).toISOString();
  let list = state.catalog.filter((g) => {
    if (q && !q.split(/\s+/).every((w) => g.search.includes(w))) return false;
    if (state.filter === "ready") return g.versions.some((v) => v.installKind === 2);
    if (state.filter === "addon") return g.versions.some((v) => v.installKind === 1);
    if (state.filter === "new") return (g.latest.uploadDate || "") > monthAgo;
    if (state.filter === "top") return g.rank && g.rank <= 100;
    return true;
  });
  const byDate = (a, b) => (b.latest.uploadDate || "").localeCompare(a.latest.uploadDate || "");
  const sorters = {
    popular: (a, b) => (a.rank || Infinity) - (b.rank || Infinity) || byDate(a, b),
    new: byDate,
    "size-desc": (a, b) => sizeBytes(b.latest.fileSize) - sizeBytes(a.latest.fileSize),
    "size-asc": (a, b) => sizeBytes(a.latest.fileSize) - sizeBytes(b.latest.fileSize),
    az: (a, b) => a.title.localeCompare(b.title, I18N.locale),
  };
  // Топ-100 всегда по месту в рейтинге.
  list = list.sort(state.filter === "top" ? sorters.popular : sorters[state.sort] || sorters.popular);
  state.filtered = list;
  state.shown = 0;
  $("#catalog-grid").innerHTML = "";
  $("#catalog-count").textContent = gameCount(list.length);
  if (!list.length && state.catalog.length) {
    $("#catalog-grid").innerHTML = `<div class="empty" style="grid-column:1/-1">${icon("search")}<span class="body-l">Ничего не найдено</span></div>`;
  }
  renderMore();
}

function renderMore() {
  const grid = $("#catalog-grid");
  const next = state.filtered.slice(state.shown, state.shown + 60);
  // И по magnet: у новинок с FreeTP после скачивания хеш заменяется настоящим.
  const owned = new Set(state.library.flatMap((g) => [g.infoHash, g.magnet].filter(Boolean)));
  grid.insertAdjacentHTML("beforeend", next.map((g, i) => {
    const idx = state.shown + i;
    const v = g.latest;
    const have = g.versions.some((x) => owned.has(x.infoHash) || (x.magnet && owned.has(x.magnet)));
    return `<button class="card sl" data-idx="${idx}">
      ${coverHTML(g.title, kindTag(v.installKind) + (g.rank && g.rank <= 100 && (state.sort === "popular" || state.filter === "top") ? `<span class="rank">#${g.rank}</span>` : ""), v.articleUrl)}
      <div class="body">
        <div class="title-m" title="${esc(g.title)}">${esc(g.title)}</div>
        <div class="meta body-s muted">
          <span>${esc(v.fileSize)}</span><span>·</span><span>${fmtDate(v.uploadDate)}</span>
          ${g.versions.length > 1 ? `<span>·</span><span>${g.versions.length} версии</span>` : ""}
        </div>
        ${have ? `<div class="label-m" style="color:var(--md-primary)">В библиотеке</div>` : ""}
      </div>
    </button>`;
  }).join(""));
  state.shown += next.length;
  observeCovers(grid);
}

function openCatalogGame(g) {
  let sel = 0;
  const linux = state.system?.platform !== "windows";
  const html = `
    <div class="hero">${coverHTML(g.title, kindTag(g.latest.installKind), g.latest.articleUrl)}</div>
    <h2 class="headline-s">${esc(g.title)}</h2>
    <div class="scroll">
      <div class="body-m muted">${g.latest.source === "onlinefix"
        ? "Раздача Online-Fix: фикс для онлайна уже внутри."
        : g.latest.installKind === 1
        ? "Фикс для онлайна скачается отдельно и установится автоматически после выбора exe."
        : g.latest.installKind === 2 ? "Онлайн-фикс уже вшит в раздачу." : "Обычная раздача FreeTP."}
        ${linux ? "Игра ставится в отдельный префикс Proton и запускается через Spacewar (480) в Steam." : ""}</div>
      <div class="title-s">Раздача</div>
      <div class="radio-list">
        ${g.versions.map((v, i) => `
          <label class="radio-item sl">
            <input type="radio" name="ver" value="${i}" ${i === 0 ? "checked" : ""}/>
            <div class="grow">
              <div class="body-l">${esc(v.release)}</div>
              <div class="body-s muted">${esc(v.fileSize)} · ${fmtDate(v.uploadDate)}${(() => { const n = (v.addons || []).filter(isFix).length; return n > 1 ? ` · ${n} варианта фикса` : n ? ` · фикс: ${esc(v.addons.find(isFix).title)}` : ""; })()}</div>
            </div>
          </label>`).join("")}
      </div>
      <label class="download-only"><input type="checkbox" id="dlg-only"/> Только скачать</label>
      <div class="body-s muted">Без автоматической установки и фиксов. Файлы останутся в папке игры.</div>
      <div class="title-s">Куда установить</div>
      <div class="field-row">
        <div class="field">
          <input id="dlg-dir" value="${esc(state.settings?.gamesDir || "")}" spellcheck="false"/>
        </div>
        <button class="btn outlined" id="dlg-browse">Обзор</button>
      </div>
      <div class="body-s muted" id="dlg-space">Проверяю свободное место…</div>
      ${linux ? `<div class="body-s muted">Внутри будет создана папка игры: раздача и установленная игра.</div>
      <div class="title-s">Куда положить префикс Proton</div>
      <div class="field-row">
        <div class="field">
          <input id="dlg-prefix" value="${esc(state.settings?.prefixesDir || "")}" placeholder="В папке игры" spellcheck="false"/>
        </div>
        <button class="btn outlined" id="dlg-prefix-browse">Обзор</button>
      </div>
      <div class="body-s muted">Префикс — это «диск C:» игры: сохранения и настройки. Пусто — внутри папки игры. Нужен раздел Linux (ext4, btrfs), не NTFS.</div>
      <label class="body-m" style="display:flex;gap:8px;align-items:center"><input type="checkbox" id="dlg-remember"/>Запомнить эти папки</label>`
      : `<div class="body-s muted">Внутри будет создана папка игры: раздача и установленная игра.</div>`}
    </div>
    <div class="dlg-actions">
      <button class="btn text has-icon" id="dlg-steam">${icon("steam")}Страница в Steam</button>
      ${g.versions[0]?.articleUrl ? `<button class="btn text has-icon" id="dlg-freetp">${icon("open")}FreeTP</button>` : ""}
      <span style="flex:1"></span>
      <button class="btn text" data-close>Отмена</button>
      <button class="btn filled has-icon" id="dlg-download">${icon("download")}Скачать</button>
    </div>`;
  openDialog(html, (dlg) => {
    observeCovers(dlg);
    let spaceRequest = 0;
    const showSpace = async () => {
      const request = ++spaceRequest;
      const box = $("#dlg-space", dlg), path = $("#dlg-dir", dlg).value.trim();
      if (!path) { box.textContent = "Укажите папку для проверки свободного места."; return; }
      try {
        const info = await invoke("dir_info", { path });
        if (request !== spaceRequest) return;
        const size = sizeBytes(g.versions[sel].fileSize);
        box.textContent = t("Загрузка: {0} · Свободно: {1}. Для распаковки и установки может потребоваться дополнительное место.",
          [g.versions[sel].fileSize || t("размер неизвестен"), info.freeBytes == null ? t("неизвестно") : fmtBytes(info.freeBytes)]);
        if (size && info.freeBytes != null && info.freeBytes < size) box.textContent += " " + t("Недостаточно места для загрузки.");
      } catch { if (request === spaceRequest) box.textContent = "Не удалось проверить свободное место."; }
    };
    $$("input[name=ver]", dlg).forEach((r) => (r.onchange = () => { sel = +r.value; showSpace(); }));
    $("#dlg-dir", dlg).onchange = showSpace;
    showSpace();
    // Страница в Steam: id берём из уже найденной обложки, иначе ищем в магазине.
    $("#dlg-steam", dlg).onclick = async (e) => {
      const b = e.currentTarget;
      const m = /\/steam\/apps\/(\d+)\//.exec(coverCache.get(g.title) || "");
      try {
        b.disabled = true;
        const url = m ? `https://store.steampowered.com/app/${m[1]}/` : await invoke("steam_page", { title: g.title });
        await invoke("open_url", { url });
      } catch (err) { fail(err); }
      b.disabled = false;
    };
    const ft = $("#dlg-freetp", dlg);
    if (ft) ft.onclick = () => invoke("open_url", { url: g.versions[sel].articleUrl || g.versions[0].articleUrl }).catch(fail);
    $("#dlg-browse", dlg).onclick = async () => {
      if (!T) return;
      const d = await T.dialog.open({ directory: true, defaultPath: $("#dlg-dir", dlg).value || state.settings?.gamesDir });
      if (d) { $("#dlg-dir", dlg).value = d; showSpace(); }
    };
    const pb = $("#dlg-prefix-browse", dlg);
    if (pb) pb.onclick = async () => {
      if (!T) return;
      const d = await T.dialog.open({ directory: true, defaultPath: $("#dlg-prefix", dlg).value || state.settings?.gamesDir });
      if (d) $("#dlg-prefix", dlg).value = d;
    };
    $("#dlg-download", dlg).onclick = async (event) => {
      const button = event.currentTarget;
      button.disabled = true;
      const downloadOnly = $("#dlg-only", dlg).checked;
      const entry = g.versions[sel];
      try {
        const dir = $("#dlg-dir", dlg).value.trim() || null;
        const prefixDir = linux ? ($("#dlg-prefix", dlg).value.trim() || null) : null;
        if (dir || state.settings?.gamesDir) {
          const info = await invoke("dir_info", { path: dir || state.settings.gamesDir });
          const required = sizeBytes(entry.fileSize);
          if (required && info.freeBytes != null && info.freeBytes < required) throw new Error("Недостаточно свободного места для загрузки. Выберите другой диск.");
        }
        await invoke("add_game", { entry, dir, prefixDir, downloadOnly });
        if (linux && $("#dlg-remember", dlg).checked)
          await saveSettings({ gamesDir: dir || state.settings.gamesDir, prefixesDir: prefixDir });
        closeDialog();
        snack(`«${g.title}» добавлена — ищу раздачу`, "Загрузки", () => go("downloads"));
        await refreshLibrary();
      } catch (e) { fail(e); } finally { button.disabled = false; }
    };
  });
}

// ───────────── Библиотека ─────────────

function refreshUpdateBadge() {
  $("#lib-badge").textContent = state.updates.size;
  $("#lib-badge").classList.toggle("hidden", !state.updates.size);
}

async function refreshLibrary() {
  try {
    state.library = await invoke("library");
    state.running = new Set(await invoke("running_games"));
    refreshUpdateBadge();
    if (T && $("#save-error")) await showSaveError(false);
  } catch (e) { fail(e); }
  if (state.view === "library") renderLibrary();
  if (state.view === "downloads") renderDownloads();
}

const STATUS = {
  downloading: ["Скачивается", ""],
  preparing: ["Проверка и создание префикса…", "warn"],
  downloaded: ["Скачано — нужна установка", "warn"],
  installing: ["Установка…", "warn"],
  needsExe: ["Выберите exe игры", "warn"],
  installed: ["Готово", ""],
};

// «Bodycam-Multiplayer-Fix-Online-v6.1.exe» → «v6.1»; «…Fix-Online-Lan.exe» → «Online-Lan».
function shortFix(t) {
  const s = t.replace(/\.exe$/i, "").trim();
  const v = /v\d+(\.\d+)*\w*$/i.exec(s);
  if (v) return v[0];
  const m = /fix[\s_-]+(.+)$/i.exec(s);
  return m ? m[1].replace(/[_]/g, " ") : "установлен";
}

// Три шага: скачана → установлена → онлайн-фикс. ok / no / wait / none.
function gameChecks(g) {
  const done = g.status !== "downloading";
  const inst = g.status === "installed";
  let fix;
  if (g.fixDetected || g.addonsApplied) fix = ["ok", g.addonApplied ? `Онлайн-фикс · ${shortFix(g.addonApplied)}` : "Онлайн-фикс"];
  else if (g.installKind === 2) fix = ["ok", "Фикс вшит в раздачу"];
  else if ((g.addons || []).some(isFix)) fix = ["no", "Онлайн-фикс не установлен"];
  // Раздачи FreeTP и Online-Fix выкладываются уже готовыми для игры по сети;
  // отдельного фикса в базе нет, значит, он внутри раздачи.
  else if (g.status === "installed") fix = ["ok", "Онлайн в раздаче"];
  else fix = ["none", "Онлайн в раздаче", "info"];
  return [
    done ? ["ok", "Скачана"] : ["wait", "Скачивается"],
    inst ? ["ok", "Установлена"] : g.status === "installing" ? ["wait", "Устанавливается"] : ["none", "Не установлена"],
    fix,
  ];
}

// Номер версии из названия раздачи: «Lethal Company v73 by Pioneer» → v73.
function releaseVersion(r) {
  const s = r || "";
  const m = /(?:^|[\s(_-])(v|ver\.?\s*|build\s*)(\d[\w.-]*)/i.exec(s);
  if (m) return (/^v$/i.test(m[1]) ? "v" : "") + m[2];
  const n = /(?:^|\s)(\d+(?:\.\d+){1,3}[a-z]?)(?=\s|$)/i.exec(s);
  return n ? n[1] : "";
}

// Четвёртый шаг — актуальность версии по базе. [состояние, текст, иконка, действие, подсказка]
function versionCheck(g, upd) {
  if (g.status === "downloading") return null;
  const v = releaseVersion(g.release);
  if (upd?.kind === "game") {
    const nv = releaseVersion(upd.entry.release);
    return ["new", nv ? t("Доступна версия {0}", [nv]) : "Есть новая версия", "download", "update", upd.entry.release];
  }
  const vs = state.versions;
  if (!vs) return state.checkingUpdates ? ["wait", "Проверяю версию…", "refresh"] : null;
  if (vs.current.has(g.id)) return ["ok", v ? t("Версия {0} актуальна", [v]) : "Версия актуальна", "check", "", t("Проверено {0}", [fmtClock(vs.at)])];
  if (vs.missing.has(g.id)) return ["none", "Версию не проверить", "info", "", "Нет данных для сравнения версий"];
  return null;
}

function fmtClock(ms) {
  return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function checksHTML(g, upd) {
  const ic = { ok: "check", no: "close", wait: "download", none: "close" };
  const items = gameChecks(g).map(([st, text, ico], i) => {
    const act = i === 2 && (st === "no" || st === "new") && g.exe ? "fix" : "";
    return [st, text, ico, act, act ? "Установить фикс" : ""];
  });
  if (upd?.kind === "fix" && g.exe) items[2] = ["new", `Новый фикс · ${shortFix(upd.fixTitle)}`, "refresh", "fix", "Установить фикс"];
  const ver = versionCheck(g, upd);
  if (ver) items.push(ver);
  return `<div class="checks">${items.map(([st, text, ico, act, tip]) =>
    `<span class="check ${st}${act ? " sl" : ""}"${act ? ` data-act="${act}"` : ""}${tip ? ` title="${esc(t(tip))}"` : ""}>${icon(ico || ic[st])}${esc(t(text))}</span>`
  ).join("")}</div>`;
}

async function showSaveError(retry) {
  const message = await invoke("library_save_error", { retry });
  $("#save-error").classList.toggle("hidden", !message);
  $("#save-error-text").textContent = message || "";
}

function libraryMatches(g) {
  const haystack = [g.title, g.catalogTitle, g.release].join(" ").toLowerCase();
  if (!state.libraryQuery.trim().toLowerCase().split(/\s+/).every(w => haystack.includes(w))) return false;
  switch (state.libraryFilter) {
    case "favorite": return !!g.favorite;
    case "installed": return g.status === "installed";
    case "updates": return state.updates.has(g.id) || !!g.updateFrom;
    case "attention": return !!g.lastError || ["downloaded","needsExe"].includes(g.status)
      || (g.status === "installed" && gameChecks(g)[2][0] === "no");
    default: return true;
  }
}

function transferDetail(g, d) {
  if (g.lastError || d?.state === "error") return t("Ошибка");
  if (g.paused || d?.state === "paused") return t("Пауза");
  if (d?.state === "copying") return t("Копирование файлов…");
  if (d?.state === "queued") return t("В очереди");
  if (d?.state === "retry") return t("Повтор через {0}", [fmtTime(d.waitingSecs)]);
  if (d?.state === "metadata") return t("Поиск пиров…");
  if (!d?.totalBytes || d.state === "initializing") return t("Проверяю файлы…");
  return t("{0}/с · осталось {1}", [fmtBytes(d.smooth || 0), fmtTime(d.etaSmooth)]);
}

function renderLibrary() {
  const list = $("#library-list");
  $("#steam-banner").classList.toggle("hidden", !state.system || state.system.steamRunning || !state.library.length);
  const visible = state.library.filter(libraryMatches);
  $("#lib-count").textContent = gameCount(visible.length);
  if (!state.library.length) {
    list.innerHTML = `<div class="empty">${icon("games")}<span class="title-l">Библиотека пуста</span>
      <span class="body-m">Найдите игру в каталоге и нажмите «Скачать»</span>
      <button class="btn tonal" data-empty-catalog>Открыть каталог</button></div>`;
    return;
  }
  if (!visible.length) {
    list.innerHTML = `<div class="empty">`+icon("search")+`<span class="body-l">Ничего не найдено</span></div>`;
    return;
  }
  const games = visible.sort((a, b) => (b.lastPlayed || b.addedAt) - (a.lastPlayed || a.addedAt));
  list.innerHTML = games.map((g) => {
    const running = state.running.has(g.id);
    let [label, cls] = STATUS[g.status] || [g.status, ""];
    if (running) [label, cls] = [g.status === "installed" ? "Запущена" : "Установщик открыт", "run"];
    if (g.updateFrom && g.status === "downloading") label = "Обновляется";
    if (g.updateFrom && g.status === "downloaded") label = "Обновление скачано — нажмите «Установить»";
    if (g.lastError) [label, cls] = ["Ошибка", "err"];
    const busy = g.updateFrom || ["downloading", "preparing", "installing"].includes(g.status);
    const upd = busy ? undefined : state.updates.get(g.id);
    const dl = state.downloads[g.id];
    const pct = dl && dl.totalBytes ? (dl.progressBytes / dl.totalBytes) * 100 : 0;

    let primary = "";
    if (running) primary = `<button class="btn tonal has-icon" data-act="stop">${icon("stop")}Остановить</button>`;
    else if (g.status === "installed") primary = `<button class="btn filled big has-icon" data-act="play">${icon("play")}Играть</button>`;
    else if (g.status === "downloaded") primary = `<button class="btn filled has-icon" data-act="install">${icon("install")}Установить</button>`;
    else if (g.status === "needsExe") primary = `<button class="btn filled has-icon" data-act="exe">${icon("exe")}Выбрать exe</button>`;
    else if (g.status === "downloading") primary = `<button class="btn tonal" data-act="downloads">${pct.toFixed(0)}%</button>`;

    return `<div class="lib-item" data-id="${esc(g.id)}">
      ${coverHTML(g.title, "", g.articleUrl)}
      <div class="info">
        <div class="title-l" title="${esc(g.title)}">${esc(g.title)}</div>
        <div class="body-s muted">${g.source === "onlinefix" ? "Online-Fix" : "FreeTP"} · ${g.updateFrom ? `${esc(g.updateFrom)} → ` : ""}${esc(g.release)}</div>
        ${g.status === "downloading"
          ? `<span class="transfer-detail body-s muted">${esc(transferDetail(g,dl))}</span>`
          : `<span class="status ${cls}"><span class="dot"></span>${esc(label)}</span>${checksHTML(g,upd)}`}
        ${upd?.kind === "game" && !running ? `<div class="update-banner">
          <span class="ico">${icon("download")}</span>
          <div class="grow"><div class="label-l">Доступно обновление</div>
            <div class="body-s">${esc(upd.entry.release)} · ${esc(upd.entry.fileSize)} · ${fmtDate(upd.entry.uploadDate)}</div></div>
          <button class="btn tonal has-icon" data-act="update">${icon("refresh")}Обновить</button>
        </div>` : ""}
        ${g.status === "downloading" ? `<div class="progress"><i style="width:${pct}%"></i></div>` : ""}
        ${g.lastError ? `<div class="body-s" style="color:var(--md-error)">${esc(g.lastError)}</div>` : ""}
        ${g.playtimeSecs ? `<div class="body-s muted">Наиграно: ${fmtTime(g.playtimeSecs)}</div>` : ""}
        <a class="body-s freetp-link" href="#" data-act="freetp">${icon("open")}${g.articleUrl ? "Страница игры на FreeTP" : "Найти на FreeTP"}</a>
      </div>
      <div class="actions">${primary}
        <button class="icon-btn sl favorite" aria-label="${t(g.favorite ? "Убрать из избранного" : "В избранное")}" data-act="favorite" aria-pressed="${!!g.favorite}" title="${t(g.favorite ? "Убрать из избранного" : "В избранное")}">${g.favorite ? "★" : "☆"}</button>
        <button class="icon-btn sl" data-act="menu" aria-label="${t("Меню игры")}">${icon("more")}</button></div>
    </div>`;
  }).join("");
  observeCovers(list);
}

// ───────────── Обновление самого лаунчера ─────────────

let appUpdate = null;
let appUpdateProgress = null;

async function checkAppUpdate(manual = false) {
  if (appUpdateProgress) return;
  const btn = $("#app-update-check");
  if (manual && btn) btn.disabled = true;
  try {
    appUpdate = await invoke("check_app_update");
    renderAppUpdate();
    if (appUpdate) snack(`Доступна новая версия OnlineFix-Launcher ${appUpdate.version}`, "Подробнее", showAppUpdate);
    else if (manual) snack("У вас последняя версия OnlineFix-Launcher");
  } catch (e) {
    if (manual) snack(`Не удалось проверить обновления: ${e}`, "Релизы", () => invoke("open_url", { url: `${REPO_URL}/releases` }));
  }
  if (btn) btn.disabled = false;
}

function renderAppUpdate() {
  const d = $("#app-update-desc"), b = $("#app-update-check");
  if (!d || !b) return;
  if (appUpdate) {
    d.textContent = t("Доступна версия {0}", [appUpdate.version + (appUpdate.date ? ` · ${fmtDate(appUpdate.date)}` : "")]);
    if (appUpdate.manualInstallReason) {
      d.textContent += ` · ${t(appUpdate.manualInstallReason)}`;
    }
    b.lastChild.textContent = t(appUpdate.manualInstallReason ? "Релизы" : "Обновить");
    b.onclick = showAppUpdate;
  } else {
    d.textContent = t("Обновления приходят с GitHub Releases");
    b.lastChild.textContent = t("Проверить обновления");
    b.onclick = () => checkAppUpdate(true);
  }
}

async function showAppUpdate() {
  if (!appUpdate || appUpdateProgress) return;
  if (appUpdate.manualInstallReason) {
    const openReleases = await confirmDialog({
      icon: "download",
      title: `OnlineFix-Launcher ${appUpdate.version}`,
      text: esc(t(appUpdate.manualInstallReason)),
      ok: "Релизы",
    });
    if (openReleases) await invoke("open_url", { url: `${REPO_URL}/releases/latest` }).catch(fail);
    return;
  }
  const ok = await confirmDialog({
    icon: "download",
    title: `OnlineFix-Launcher ${appUpdate.version}`,
    text: `${esc(t("Сейчас у вас {0}.", [appUpdate.current]))}${appUpdate.notes
      ? `<div class="release-notes">${esc(appUpdate.notes)}</div>` : ""}
      После установки лаунчер перезапустится. Загрузки игр продолжатся сами.`,
    ok: "Обновить и перезапустить",
  });
  if (!ok || appUpdateProgress) return;
  appUpdateProgress = { stage: "downloading", progressBytes: 0, totalBytes: null };
  updateDownloadsBadge();
  go("downloads");
  try { await invoke("install_app_update"); } catch (e) {
    appUpdateProgress = null;
    updateDownloadsBadge();
    if (state.view === "downloads") renderDownloads();
    snack(t(String(e)), "Релизы", () => invoke("open_url", { url: `${REPO_URL}/releases` }));
  }
}

// ───────────── Обновления ─────────────

const AUTO_UPDATE_INTERVAL_MS = 5 * 60 * 1000;
let autoUpdateTimer = null;
function syncAutoUpdateSchedule() {
  if (autoUpdateTimer) clearInterval(autoUpdateTimer);
  autoUpdateTimer = state.settings?.autoUpdate
    ? setInterval(() => checkUpdates(false, true), AUTO_UPDATE_INTERVAL_MS) : null;
}

async function checkUpdates(manual = false, autoApply = false) {
  const btn = $("#lib-check-updates");
  if (state.checkingUpdates) {
    if (manual) {
      state.manualUpdateQueued = true;
      if (btn) btn.disabled = true;
      snack(t("Проверяю версию…"));
    }
    return;
  }
  state.checkingUpdates = true;
  if (btn) btn.disabled = manual;
  if (state.view === "library") renderLibrary();
  let failed = null;
  try {
    const r = await invoke("check_updates", { manual: manual || autoApply });
    state.updates = new Map(r.updates.map((u) => [u.id, u]));
    state.versions = { current: new Set(r.current), missing: new Set(r.missing), at: Date.now() };
    if (manual) {
      const n = r.updates.filter((u) => u.kind === "game").length;
      const checked = r.current.length + n;
      if (!checked || checked < r.total) {
        snack(t("Проверено игр: {0} из {1}. Доступно обновлений игр: {2}", [checked, r.total, n]));
      } else {
        snack(n ? t("Обновления есть у игр: {0}", [n]) : t("Все игры обновлены до последней версии"));
      }
    }
  } catch (e) {
    failed = e;
    console.warn("check_updates:", e);
    if (manual) {
      state.versions = null;
      state.updates.clear();
      snack(String(e));
    }
  }
  // Свежий список фиксов мог подтянуться в библиотеку.
  try { state.library = await invoke("library"); } catch {}

  let autoStarted = 0;
  if (!failed && autoApply && state.settings?.autoUpdate) {
    for (const [id, u] of [...state.updates.entries()]) {
      if (u.kind !== "game" || !u.entry) continue;
      const g = state.library.find((x) => x.id === id);
      if (!g || g.skippedUpdate === u.entry.magnet || state.running.has(g.id) || g.status === "downloading" || g.updateFrom) continue;
      try {
        await invoke("start_game_update", { id: g.id, entry: u.entry });
        state.updates.delete(g.id);
        autoStarted++;
        snack(t("Автообновление: «{0}»", [g.title]), "Загрузки", () => go("downloads"));
      } catch (e) {
        console.warn("auto_update:", g.id, e);
      }
    }
    if (autoStarted) {
      try { state.library = await invoke("library"); } catch {}
    }
  }

  refreshUpdateBadge();
  if (state.view === "library") renderLibrary();
  state.checkingUpdates = false;
  if (state.manualUpdateQueued) {
    state.manualUpdateQueued = false;
    return checkUpdates(true);
  }
  if (btn) btn.disabled = false;
  if (state.view === "library") renderLibrary();
}

async function updateGame(g) {
  const u = state.updates.get(g.id);
  if (!u?.entry) return;
  const portable = g.exe && g.exe.replaceAll("\\", "/").includes("/download/");
  const ok = await confirmDialog({
    icon: "download",
    title: `Обновить «${g.title}»?`,
    text: `${esc(g.release)} → <b>${esc(u.entry.release)}</b> (${esc(u.entry.fileSize)}, ${fmtDate(u.entry.uploadDate)}).<br><br>${t("Новая версия займёт отдельную папку. Предыдущую можно вернуть через меню игры.")}${portable && !g.downloadOnly ? "" : "<br><br>После загрузки нажмите «Установить»."}`,
    ok: "Обновить",
  });
  if (!ok) return;
  try {
    await invoke("start_game_update", { id: g.id, entry: u.entry });
    state.updates.delete(g.id);
    state.versions?.current.delete(g.id);
    $("#lib-badge").textContent = state.updates.size;
    $("#lib-badge").classList.toggle("hidden", !state.updates.size);
    snack(`Обновляю «${g.title}»`, "Загрузки", () => go("downloads"));
  } catch (e) { fail(e); }
  refreshLibrary();
}

async function onLibraryAction(id, act, anchor) {
  const g = state.library.find((x) => x.id === id);
  if (!g) return;
  try {
    switch (act) {
      case "favorite": await invoke("update_game", {id, patch:{favorite:!g.favorite}}); break;
      case "play": return await playGame(g);
      case "stop": await invoke("stop_game", { id }); break;
      case "install": return await installGame(g);
      case "exe": return await pickExe(g);
      case "downloads": return go("downloads");
      case "fix": return await applyFix(g);
      case "freetp": return await invoke("open_url", { url: freetpUrl(g) });
      case "update": return await updateGame(g);
      case "menu": return showMenu(anchor, gameMenu(g));
    }
  } catch (e) { fail(e); }
  refreshLibrary();
}

function gameMenu(g) {
  const items = [
    { icon: "tune", label: "Параметры запуска", run: () => gameSettings(g) },
    { icon: "exe", label: "Сменить exe", run: () => pickExe(g) },
  ];
  if (["downloaded", "needsExe", "installed"].includes(g.status))
    items.push({ icon: "install", label: "Запустить установщик снова", run: () => installGame(g) });
  if (g.addons?.length && g.exe)
    items.push({ icon: "wrench", label: g.addonsApplied ? "Сменить или переустановить фикс…" : "Установить фикс…", run: () => applyFix(g) });
  items.push("-",
    { icon: "folder", label: "Папка игры", run: () => invoke("open_dir", { id: g.id, which: g.exe ? "exe" : "root" }).catch(fail) });
  if (state.system?.platform === "linux")
    items.push({ icon: "folder", label: "Префикс (drive_c)", run: () => invoke("open_dir", { id: g.id, which: "prefix" }).catch(fail) });
  items.push({ icon: "open", label: g.articleUrl ? "Страница на FreeTP" : "Найти на FreeTP", run: () => invoke("open_url", { url: freetpUrl(g) }).catch(fail) });
  if (g.previous && !state.running.has(g.id) && !["installing", "preparing"].includes(g.status))
    items.push({icon:"refresh", label:g.updateFrom ? "Отменить обновление" : "Вернуть предыдущую версию", run: () => rollbackGame(g)});
  items.push({icon:"download", label:"Копия сохранений", run: () => backupGame(g)});
  items.push("-", { icon: "delete", label: "Удалить", danger: true, run: () => removeGame(g) });
  return items;
}

// Страница игры на FreeTP; если её нет в базе (раздача Online-Fix) — поиск по названию.
function freetpUrl(g) {
  if (g.articleUrl) return g.articleUrl;
  const name = (g.catalogTitle || g.title || "").replace(/\s+v?\d[\w.]*$/i, "");
  return `https://freetp.org/index.php?do=search&subaction=search&story=${encodeURIComponent(name)}`;
}

async function playGame(g) {
  if (g.spacewar) {
    const sys = await invoke("system_status");
    state.system = sys;
    if (!sys?.steamRunning) {
      const start = await confirmDialog({
        icon: "steam", title: "Steam не запущен",
        text: "Онлайн-фикс подключается к Steam через Spacewar (AppID 480). Без запущенного Steam мультиплеер работать не будет.",
        ok: "Запустить Steam", cancel: "Играть без Steam",
      });
      if (start === null) return;
      if (start) {
        try { await invoke("start_steam"); } catch (e) { fail(e); return; }
        snack("Steam запускается…");
        for (let i = 0; i < 20; i++) {
          await new Promise(resolve => setTimeout(resolve, 1000));
          state.system = await invoke("system_status").catch(() => null);
          if (state.system?.steamRunning) break;
        }
        if (!state.system?.steamRunning) { fail(t("Steam не запущен")); return; }
      }
    }
  }
  await invoke("launch_game", { id: g.id });
  snack(`Запускаю «${g.title}»…`);
  refreshLibrary();
}

async function installGame(g) {
  const info = await invoke("dir_info", { path: g.dir });
  if (info.freeBytes != null) {
    const proceed = await confirmDialog({ title: "Место для установки", text: esc(t("Свободно: {0}. Для распаковки и установки может понадобиться дополнительное место.", [fmtBytes(info.freeBytes)])), ok: "Продолжить" });
    if (!proceed) return;
  }
  snack("Готовлю установку…");
  const kind = await invoke("install_game", { id: g.id });
  if (kind === "cancelled") { snack("Файлы сохранены"); return refreshLibrary(); }
  if (kind === "installer") {
    snack("Установка запущена. Если откроется окно установщика — папка уже подставлена, просто жмите «Далее».");
  } else {
    snack("Установщик не найден — игра портативная, выберите exe");
    await pickExe(g);
  }
  refreshLibrary();
}

async function pickExe(g) {
  snack("Ищу exe игры…");
  const list = await invoke("find_executables", { id: g.id });
  openDialog(`
    <span class="dlg-icon">${icon("exe")}</span>
    <h2 class="headline-s" style="text-align:center">Какой файл запускает игру?</h2>
    <div class="body-m muted">Найденные exe — самые вероятные сверху. Обычно это exe с названием игры (у UE-игр — *-Win64-Shipping.exe).</div>
    ${list.length ? `<div class="radio-list">${list.map((p, i) => {
      const name = p.split(/[\\/]/).pop();
      return `<label class="radio-item sl"><input type="radio" name="exe" value="${i}" ${i === 0 ? "checked" : ""}/>
        <div class="grow"><div class="body-l">${esc(name)}</div><div class="body-s muted">${esc(p)}</div></div></label>`;
    }).join("")}</div>` : `<div class="body-m">Exe не найдены автоматически — укажите вручную.</div>`}
    <div class="dlg-actions">
      <button class="btn text" id="exe-manual">Выбрать вручную…</button>
      <span style="flex:1"></span>
      <button class="btn text" data-close>Отмена</button>
      <button class="btn filled" id="exe-ok" ${list.length ? "" : "disabled"}>Готово</button>
    </div>`, (dlg) => {
    const done = async (path) => {
      closeDialog();
      snack(!g.downloadOnly && g.addons?.length && !g.addonsApplied ? "Сохраняю и ставлю фикс…" : "Сохраняю…");
      try { snack(await invoke("set_executable", { id: g.id, path })); } catch (e) { fail(e); }
      refreshLibrary();
    };
    $("#exe-ok", dlg).onclick = () => {
      const r = $("input[name=exe]:checked", dlg);
      if (r) done(list[+r.value]);
    };
    $("#exe-manual", dlg).onclick = async () => {
      if (!T) return;
      try {
        const path = await T.dialog.open({ multiple: false, directory: false, defaultPath: g.installDir || g.dir, filters: [{ name: "Windows exe", extensions: ["exe", "EXE"] }] });
        if (path) done(path);
      } catch (e) { fail(e); }
    };
  });
}

// Такой же отбор, как Addon::is_fix в Rust: прямая ссылка, не мод-пак, не optional.
const isFix = (a) => (!a.kind || ["fix", "addon"].includes(a.kind)) && !a.optional && a.delivery !== "magnet" && /^https?:/.test(a.uris?.[0] || "") && !/mod pack/i.test(a.title || "");

async function applyFix(g) {
  const fixes = (g.addons || []).map((a, i) => ({ ...a, i })).filter(isFix);
  const extras = (g.addons || []).filter((a) => !isFix(a));
  if (!fixes.length) {
    snack("Для игры нет фикса с прямой ссылкой", g.articleUrl ? "Открыть страницу" : null, () => invoke("open_url", { url: g.articleUrl }));
    return;
  }
  // Варианты фикса не суммируются (новая версия / старая, Steam / LAN) — ставится один.
  const index = fixes.length === 1 && g.installKind !== 2 ? fixes[0].i : await chooseFix(g, fixes, extras);
  if (index == null) return;
  snack("Скачиваю фикс… Если откроется окно сайта — подождите ~30 секунд, кнопка нажмётся сама.");
  try {
    const n = await invoke("apply_addons", { id: g.id, index });
    snack(n === 0 ? "Файлы сохранены" : `Фикс установлен (${n} файлов)`);
  } catch (e) {
    snack(String(e), g.articleUrl ? "Открыть страницу" : null, () => invoke("open_url", { url: g.articleUrl }));
  }
  refreshLibrary();
}

function chooseFix(g, fixes, extras) {
  return new Promise((resolve) => {
    let sel = fixes.findIndex((f) => f.title === g.addonApplied);
    if (sel < 0) sel = 0;
    let done = false;
    const finish = (v) => { if (!done) { done = true; resolve(v); } };
    const dlg = openDialog(`
      <span class="dlg-icon">${icon("wrench")}</span>
      <h2 class="headline-s">Онлайн-фикс</h2>
      <div class="body-m muted">${g.installKind === 2
        ? "Фикс уже вшит в раздачу. Ставьте отдельный, только если онлайн не работает или нужна другая версия."
        : "Ставится один вариант: новый заменит файлы предыдущего. Обычно сверху самая новая версия."}</div>
      <div class="radio-list">
        ${fixes.map((f, k) => `
          <label class="radio-item sl">
            <input type="radio" name="fix" value="${k}" ${k === sel ? "checked" : ""}/>
            <div class="grow">
              <div class="body-l">${esc(f.title)}</div>
              <div class="body-s muted">${f.title === g.addonApplied ? "Установлен сейчас" : f.fileSize ? esc(f.fileSize) : "freetp.org"}</div>
            </div>
          </label>`).join("")}
      </div>
      ${extras.length ? `<div class="body-s muted">Ещё есть дополнения, которые ставятся вручную со страницы игры: ${extras.map((a) => esc(a.title)).join(", ")}.</div>` : ""}
      <div class="dlg-actions">
        <button class="btn text" data-close>Отмена</button>
        <button class="btn filled has-icon" id="fix-ok">${icon("download")}Установить</button>
      </div>`, (d) => {
      $$("input[name=fix]", d).forEach((r) => (r.onchange = () => (sel = +r.value)));
      $("#fix-ok", d).onclick = () => { finish(fixes[sel].i); closeDialog(); };
    });
    dlg.addEventListener("close", () => finish(null), { once: true });
  });
}

async function rollbackGame(g) {
  if (!g.previous) return;
  const ok = await confirmDialog({
    title: g.updateFrom ? "Отменить обновление" : "Вернуть предыдущую версию",
    text: `<b>${esc(g.previous.release)}</b><br>${t("Обе папки останутся на диске. Общие сохранения и внешние установки не откатываются.")}`,
    ok: "Вернуть версию",
  });
  if (!ok) return;
  try {
    await invoke("rollback_game", {id:g.id});
    state.updates.delete(g.id);
    state.versions?.current.delete(g.id);
    await refreshLibrary();
    await pollDownloads();
  } catch (e) { fail(e); }
}

async function exportBackup(game, prefix) {
  try {
    const path = await invoke("export_backup", {id:game?.id || null, prefix});
    if (path) snack(t("Копия сохранена — {0}", [path]));
  } catch (e) { fail(e); }
}

function backupGame(g) {
  const linux = state.system?.platform === "linux";
  openDialog(`<h2 class="headline-s">Копия сохранений</h2>
    <div class="body-m muted">Выберите папку сохранений, затем место для архива TAR вне папки игры.</div>
    ${linux ? `<p class="backup-path body-s">${esc(g.prefixDir || g.dir + "/prefix")}</p>` : ""}
    <div class="dlg-actions"><button class="btn text" data-close>Отмена</button>
      <button id="backup-dir" class="btn tonal">Выбрать папку</button>
      ${linux ? '<button id="backup-prefix" class="btn filled">Весь префикс</button>' : ""}
    </div>`, dlg => {
      $("#backup-dir", dlg).onclick = () => { closeDialog(); exportBackup(g, false); };
      if (linux) $("#backup-prefix", dlg).onclick = () => { closeDialog(); exportBackup(g, true); };
    });
}

async function removeGame(g) {
  const linux = state.system?.platform === "linux";
  openDialog(`
    <span class="dlg-icon">${icon("delete")}</span>
    <h2 class="headline-s" style="text-align:center">Удалить «${esc(g.title)}»?</h2>
    <label class="download-only"><input type="checkbox" id="rm-files"/>Удалить файлы с диска</label>
    <div class="backup-path body-s muted">${esc(g.dir)}</div>
    ${linux ? `<label class="download-only"><input id="rm-keep" type="checkbox" checked disabled/>Сохранить префикс Proton</label>
    <div class="backup-path body-s muted">${esc(g.prefixDir || g.dir + "/prefix")}</div>` : ""}
    <div class="body-m">Сохранения внутри удаляемых папок будут потеряны.</div>
    <div class="dlg-actions"><button class="btn text" id="rm-backup">Копия сохранений</button>
      <button class="btn text" data-close>Отмена</button><button class="btn error" id="rm-ok">Удалить</button></div>`, dlg => {
    if (linux) $("#rm-files", dlg).onchange = e => { $("#rm-keep", dlg).disabled = !e.target.checked; };
    $("#rm-backup", dlg).onclick = () => backupGame(g);
    $("#rm-ok", dlg).onclick = async () => {
      const deleteFiles = $("#rm-files", dlg).checked;
      const keepPrefix = linux && $("#rm-keep", dlg).checked;
      closeDialog();
      try {
        await invoke("remove_game", { id:g.id, deleteFiles, keepPrefix });
        state.updates.delete(g.id);
        snack("Удалено");
      } catch (e) { fail(e); }
      refreshLibrary();
    };
  });
}

async function gameSettings(g) {
  const linux = state.system?.platform === "linux";
  const protons = linux ? await invoke("list_protons").catch(() => []) : [];
  openDialog(`
    <h2 class="headline-s">Параметры: ${esc(g.title)}</h2>
    <div class="scroll">
      <div class="field"><label>Название</label><input id="gs-title" value="${esc(g.title)}"/></div>
      <div class="row" style="padding:0">
        <div class="grow"><div class="body-l">Онлайн через Steam (Spacewar 480)</div>
          <div class="body-s muted">SteamAppId=480 + DLL overrides Online-Fix</div></div>
        <label class="switch"><input type="checkbox" id="gs-spacewar" ${g.spacewar ? "checked" : ""}/><span></span></label>
      </div>
      ${linux ? `<div class="field"><label>Proton</label><select id="gs-proton" class="md-native">
        <option value="">Как в настройках</option>
        ${protons.map((p) => `<option ${g.proton === p.name ? "selected" : ""}>${esc(p.name)}</option>`).join("")}
      </select></div>` : ""}
      <div class="field"><label>Аргументы запуска</label><input id="gs-args" value="${esc(g.launchArgs)}" placeholder="-dx11 -windowed"/></div>
      <div class="field"><label>Переменные окружения</label><input id="gs-env" value="${esc(g.env)}" placeholder="DXVK_HUD=fps PROTON_USE_WINED3D=1"/></div>
      ${linux ? `<div class="field"><label>WINEDLLOVERRIDES</label><textarea id="gs-dll" placeholder="OnlineFix64=n;SteamOverlay64=n;winmm=n,b;dnet=n;steam_api64=n,b;winhttp=n,b">${esc(g.dllOverrides)}</textarea>
        <span class="hint">Пусто — стандартный набор для Online-Fix</span></div>` : ""}
      <dl class="kv body-s">
        <dt>exe</dt><dd style="word-break:break-all">${esc(g.exe || "—")}</dd>
        ${state.system?.platform === "windows" ? "" : `<dt>Префикс</dt><dd style="word-break:break-all">${esc(g.prefixDir || `${g.dir}/prefix`)}</dd>`}
      </dl>
    </div>
    <div class="dlg-actions"><button class="btn text" data-close>Отмена</button><button class="btn filled" id="gs-save">Сохранить</button></div>`, (dlg) => {
    if (linux) mdSelect($("#gs-proton", dlg));
    $("#gs-save", dlg).onclick = async () => {
      const patch = {
        title: $("#gs-title", dlg).value,
        spacewar: $("#gs-spacewar", dlg).checked,
        proton: $("#gs-proton", dlg)?.value,
        launchArgs: $("#gs-args", dlg).value,
        env: $("#gs-env", dlg).value,
        dllOverrides: $("#gs-dll", dlg)?.value,
      };
      try { await invoke("update_game", { id: g.id, patch }); closeDialog(); snack("Сохранено"); } catch (e) { fail(e); }
      refreshLibrary();
    };
  });
}

// ───────────── Загрузки ─────────────

async function pollDownloads() {
  try {
    const list = await invoke("downloads");
    // Сглаживаем скорость (EMA), чтобы цифры не прыгали каждую секунду.
    const prev = state.downloads;
    for (const d of list) {
      const old = prev[d.id]?.smooth;
      d.smooth = old == null || d.state === "paused" ? d.speedBps : old * 0.8 + d.speedBps * 0.2;
      const left = Math.max(0, d.totalBytes - d.progressBytes);
      d.etaSmooth = d.smooth > 1024 ? Math.round(left / d.smooth) : null;
    }
    state.downloads = Object.fromEntries(list.map((d) => [d.id, d]));
    const active = list.length;
    updateDownloadsBadge();
    if (state.view === "downloads") renderDownloads();
    if (state.view === "library" && active) {
      // Обновляем только прогресс, не перерисовывая всё.
      for (const d of list) {
        const row = $(`.lib-item[data-id="${CSS.escape(d.id)}"]`);
        if (!row) continue;
        const pct = d.totalBytes ? (d.progressBytes / d.totalBytes) * 100 : 0;
        const detail = $(".transfer-detail", row);
        const game = state.library.find(g => g.id === d.id);
        if (detail && game) detail.textContent = transferDetail(game, d);
        const bar = $(".progress > i", row); if (bar) bar.style.width = `${pct}%`;
        const btn = $('[data-act="downloads"]', row); if (btn) btn.textContent = `${pct.toFixed(0)}%`;
      }
    }
  } catch { /* сессия ещё стартует */ }
}

function updateDownloadsBadge() {
  const active = Object.keys(state.downloads).length + (appUpdateProgress ? 1 : 0);
  $("#dl-badge").textContent = active;
  $("#dl-badge").classList.toggle("hidden", !active);
}

function appUpdateRow() {
  const d = appUpdateProgress;
  const known = d.totalBytes > 0;
  const pct = known ? Math.min(100, d.progressBytes / d.totalBytes * 100) : 0;
  const stage = d.stage === "verifying" ? t("Проверка обновления…")
    : d.stage === "installing" ? t("Установка обновления…") : t("Загрузка обновления…");
  const size = known ? t("{0} из {1}", [fmtBytes(d.progressBytes), fmtBytes(d.totalBytes)])
    : d.stage === "downloading" ? fmtBytes(d.progressBytes) : "";
  return { id: "__app_update__", html: `<div class="list-item" data-id="__app_update__">
    <div class="lead">${icon("download")}</div><div class="grow">
    <div class="title-m">OnlineFix-Launcher</div>
    <div class="progress ${known ? "" : "indet"}"><i style="width:${pct}%"></i></div>
    <div class="body-s muted">${stage}${size ? ` · ${size}` : ""}</div></div>
    <span class="label-l">${known ? pct.toFixed(1) + "%" : ""}</span></div>` };
}

function renderDownloads() {
  const box = $("#downloads-list");
  const games = state.library.filter((g) => g.status === "downloading");
  if (!games.length && !appUpdateProgress) {
    box.innerHTML = `<div class="empty">${icon("download")}<span class="title-l">Нет активных загрузок</span></div>`;
    return;
  }
  const rows = [...(appUpdateProgress ? [appUpdateRow()] : []), ...games.map((g) => downloadRow(g))];
  // Опрос идёт раз в секунду. Если пересоздавать весь список, клик, попавший
  // между нажатием и отпусканием кнопки, теряется — поэтому правим строки на месте.
  const list = $(".list", box);
  const ids = list ? $$(":scope > .list-item", list).map((el) => el.dataset.id) : [];
  if (list && ids.length === rows.length && rows.every((r, i) => r.id === ids[i])) {
    rows.forEach((r, i) => {
      const el = list.children[i];
      const tmp = document.createElement("div");
      tmp.innerHTML = r.html;
      const fresh = tmp.firstElementChild;
      // Прогресс: только ширину и класс, чтобы не сбить анимацию волны.
      const bar = $(".progress", el), nbar = $(".progress", fresh);
      bar.className = nbar.className;
      $("i", bar).style.width = $("i", nbar).style.width;
      $(".body-s", el).innerHTML = $(".body-s", fresh).innerHTML;
      $(".label-l", el).textContent = $(".label-l", fresh).textContent;
      $(".title-m", el).textContent = $(".title-m", fresh).textContent;
      if (r.id === "__app_update__") return;
      $('[data-dl="error"]', el).className = $('[data-dl="error"]', fresh).className;
      const btn = $('[data-dl]:not([data-dl="remove"]):not([data-dl="folder"]):not([data-dl="error"])', el), nbtn = $('[data-dl]:not([data-dl="remove"]):not([data-dl="folder"]):not([data-dl="error"])', fresh);
      btn.title = t(nbtn.title);
      btn.disabled = nbtn.disabled;
      if (btn.dataset.dl !== nbtn.dataset.dl) {
        btn.dataset.dl = nbtn.dataset.dl;
        btn.title = t(nbtn.title);
        btn.innerHTML = nbtn.innerHTML;
      }
    });
    return;
  }
  box.innerHTML = `<div class="list">${rows.map((r) => r.html).join("")}</div>`;
}

function downloadRow(g) {
  {
    const d = state.downloads[g.id];
    const pct = d && d.totalBytes ? (d.progressBytes / d.totalBytes) * 100 : 0;
    const paused = d?.state === "paused" || !!g.paused;
    const failed = d?.state === "error" || (!d && !!g.lastError);
    const meta = d?.state === "metadata";
    const init = !failed && !paused && (!d || meta || d.state === "initializing" || !d.totalBytes);
    const line = failed ? esc(t(g.lastError || d?.error || "Ошибка"))
      : meta ? t("Поиск пиров…") + " " + fmtTime(d.waitingSecs)
      : (d?.totalBytes ? t("{0} из {1}", [fmtBytes(d.progressBytes), fmtBytes(d.totalBytes)]) + " · " : "")
        + esc(transferDetail(g, d));
    return { id: g.id, html: `<div class="list-item" data-id="${esc(g.id)}">
      <div class="lead">${icon("download")}</div>
      <div class="grow">
        <div class="title-m">${esc(g.title)}</div>
        <div class="progress ${init ? "indet" : paused ? "paused" : ""}"><i style="width:${pct}%"></i></div>
        <div class="body-s muted">${line}${!failed && d?.error ? ` · <span style="color:var(--md-error)">${esc(d.error)}</span>` : ""}</div>
      </div>
      <span class="label-l">${init || failed || !d?.totalBytes ? "" : pct.toFixed(1) + "%"}</span>
      <button class="icon-btn sl" data-dl="${paused || failed ? "resume" : "pause"}" title="${failed ? "Повторить" : paused ? "Продолжить" : "Пауза"}" ${meta || (!d && !failed && !paused) ? "disabled" : ""}>${icon(paused || failed ? "play" : "pause")}</button>
      <button class="icon-btn sl ${g.lastError || d?.error ? "" : "hidden"}" data-dl="error" title="Подробнее об ошибке">${icon("error")}</button>
      <button class="icon-btn sl" data-dl="folder" title="Открыть папку игры">${icon("folder")}</button>
      <button class="icon-btn sl" data-dl="remove" title="${g.updateFrom && g.previous ? "Отменить обновление" : "Отменить"}">${icon("close")}</button>
    </div>` };
  }
}

// ───────────── Настройки ─────────────

async function renderSettings() {
  try {
    const [settings, protons, sys] = await Promise.all([invoke("get_settings"), invoke("list_protons"), invoke("system_status")]);
    state.settings = settings; state.system = sys;
    $("#set-games-dir").value = settings.gamesDir;
    $("#set-prefixes-dir").value = settings.prefixesDir || "";
    $("#set-limit").value = settings.downloadLimitMbps || 0;
    $("#set-auto-update").checked = !!settings.autoUpdate;
    $("#set-parallel").value = settings.parallelDownloads || 2;
    const win = sys.platform === "windows";
    $("#proton-section").classList.toggle("hidden", win);
    $("#prefixes-row").classList.toggle("hidden", win);
    $("#set-umu").checked = settings.useUmu && sys.umu;
    $("#set-umu").disabled = !sys.umu;
    $("#umu-desc").textContent = sys.umu
      ? "umu-run найден: игры запускаются в контейнере Steam Runtime, с исправлениями protonfixes. Необязательно — без него игры идут через Proton напрямую"
      : "Необязательно. umu-run не установлен — чтобы включить, поставьте пакет umu-launcher из репозитория дистрибутива. Без него игры идут через Proton напрямую";
    $("#set-overlay").checked = settings.steamOverlay !== false;
    $("#set-log").checked = settings.protonLog;
    $("#set-proton").innerHTML = protons.length
      ? `<option value="">Автоматически (${esc(protons[0].name)})</option>` + protons.map((p) => `<option ${settings.proton === p.name ? "selected" : ""}>${esc(p.name)}</option>`).join("")
      : `<option value="">Proton не найден</option>`;
    mdSelect($("#set-proton"));
    const custom = protons.filter((p) => /ge-proton|cachyos|dwproton|wineland|proton-em/i.test(p.name)).map((p) => p.name);
    $("#pm-summary").textContent = custom.length
      ? t("Установлено: {0}", [custom.slice(0, 4).join(", ") + (custom.length > 4 ? "…" : "")])
      : t("Не установлен.");
    $("#set-wayland").checked = !!settings.wayland;
    renderThemeSettings();
    renderLangSelect($("#set-lang"));

    const row = (ok, title, sub, action = "") => `<div class="row">
      <span style="color:${ok ? "var(--md-primary)" : "var(--md-error)"}">${icon(ok ? "ok" : "error")}</span>
      <div class="grow"><div class="body-l">${title}</div><div class="body-m muted">${sub}</div></div>${action}</div>`;
    $("#system-status").innerHTML =
      row(!!sys.steamRoot, "Steam", sys.steamRoot ? esc(sys.steamRoot) : "Не найден — установите Steam (нужен для онлайна)") +
      row(sys.steamRunning, sys.steamRunning ? "Steam запущен" : "Steam не запущен", "Для Spacewar (480) клиент Steam должен работать",
        sys.steamRunning ? "" : `<button class="btn tonal" id="sys-start-steam">Запустить</button>`) +
      (win
        ? row(true, "Proton не нужен", "На Windows игры и установщики запускаются напрямую")
        : row(sys.protons > 0, `Proton: ${sys.protons}`,
            sys.protons ? "Версии из Steam и compatibilitytools.d" : "Не найден — можно скачать GE-Proton автоматически",
            sys.protons ? "" : `<button class="btn tonal" id="sys-ge-proton">Скачать GE-Proton</button>`)) +
      row(!!sys.archiver, "Архиватор", sys.archiver ? esc(sys.archiver)
        : win ? "Архиватор недоступен — проверьте права доступа к папке кэша или установите 7-Zip" : "Установите p7zip (7z) — нужен для фиксов") +
      "";
    const ge = $("#sys-ge-proton");
    if (ge) ge.onclick = async () => {
      ge.disabled = true;
      ge.textContent = t("Скачивание…");
      try {
        const r = await invoke("install_ge_proton");
        snack(r.already ? `${r.tag} — уже последняя версия` : `${r.tag} установлен`);
      } catch (e) { fail(e); }
      renderSettings();
    };
    const b = $("#sys-start-steam");
    if (b) b.onclick = () => invoke("start_steam").then(() => { snack("Steam запускается…"); setTimeout(renderSettings, 8000); }).catch(fail);
  } catch (e) { fail(e); }
}

// ───────────── Менеджер Proton (как в Faugus Launcher) ─────────────
// Сборки: вкладки-чипы; у каждой — «<сборка> Latest» (обновляется сама при запуске)
// и список версий с кнопками «Скачать» / «Удалить» / «Отмена» и волнистой полоской.

const PROTON_KINDS = [
  { kind: "ge", title: "GE-Proton", desc: "Рекомендуется для игр с онлайн-фиксом: работает без Steam Runtime и содержит больше исправлений для игр. При «Автоматически» берётся самая новая версия GE." },
  { kind: "cachyos", title: "CachyOS", desc: "Сборка CachyOS: свежий Wine, оптимизации и патчи производительности. Обычная x86_64 — идёт на любом процессоре и дистрибутиве" },
  { kind: "cachyos-v3", title: "CachyOS v3", desc: "Та же сборка, оптимизированная под x86-64-v3 (AVX2): немного быстрее, но только для процессоров Intel с 2013 года (Haswell) и AMD Zen" },
  { kind: "dw", title: "DW-Proton", desc: "Dawn Winery: форк Proton-CachyOS с исправлениями для игр, которые плохо идут в обычном Proton" },
  { kind: "wineland", title: "Wineland", desc: "Proton-Wineland: форк Proton-CachyOS от nanomatters со своими патчами Wine" },
  { kind: "em", title: "Proton-EM", desc: "От автора Wayland-драйвера Wine: лучшая поддержка Wayland и HDR. Включите «Wayland» в настройках" },
];
// Идущие загрузки: «kind:id» → проценты (id — тег или "latest"). Живут и после закрытия окна.
const protonJobs = new Map();
let pmKind = "ge";

async function protonManager() {
  const sys = await invoke("system_status").catch(() => ({}));
  openDialog(`
    <h2 class="headline-s">Менеджер Proton</h2>
    <div class="chips pm-chips">${PROTON_KINDS.map((k) =>
      `<button class="chip ${k.kind === pmKind ? "selected" : ""}" data-kind="${k.kind}">${icon("check")}${esc(k.title)}</button>`).join("")}</div>
    <div class="body-m muted pm-desc"></div>
    <div class="scroll pm-scroll"><div class="list pm-list"></div></div>
    <div class="dlg-actions">
      <button class="btn text has-icon" id="pm-refresh">${icon("refresh")}Обновить список</button>
      <span class="grow"></span>
      <button class="btn filled" data-close>Закрыть</button>
    </div>`, (dlg) => {
    const list = $(".pm-list", dlg);
    let data = null;

    const jobKey = (id) => `${pmKind}:${id}`;
    const rowHTML = ({ id, title, sub, installed, path, disabled }) => {
      const busy = protonJobs.has(jobKey(id));
      const pct = protonJobs.get(jobKey(id)) ?? 0;
      const btn = busy
        ? `<button class="btn text" data-pm="cancel">Отмена</button>`
        : installed
          ? `<button class="btn tonal pm-remove" data-pm="remove" data-path="${esc(path)}">Удалить</button>`
          : `<button class="btn tonal has-icon" data-pm="install" ${disabled ? "disabled" : ""}>${icon("download")}Скачать</button>`;
      return `<div class="list-item pm-row" data-id="pm:${esc(pmKind)}:${esc(id)}" data-pmid="${esc(id)}">
        <div class="grow">
          <div class="title-m">${esc(title)}${installed ? ` <span class="pm-badge">${icon("check")}${t("установлен")}</span>` : ""}</div>
          <div class="body-s muted">${sub}</div>
          <div class="progress ${busy && !pct ? "indet" : ""}" ${busy ? "" : "hidden"}><i style="width:${pct}%"></i></div>
        </div>${btn}</div>`;
    };

    const render = () => {
      const meta = PROTON_KINDS.find((k) => k.kind === pmKind);
      const v3off = pmKind === "cachyos-v3" && !sys.cpuV3;
      $(".pm-desc", dlg).textContent = v3off
        ? t("Ваш процессор не поддерживает x86-64-v3 — используйте обычный Proton-CachyOS")
        : t(meta.desc);
      if (!data) { list.innerHTML = `<div class="list-item"><div class="spinner" style="margin:auto"></div></div>`; return; }
      if (data.error) { list.innerHTML = `<div class="list-item"><div class="body-m" style="color:var(--md-error)">${esc(data.error)}</div></div>`; return; }
      const latestSub = data.latestInstalled != null
        ? `${t("Всегда последняя версия, обновляется сама при запуске лаунчера")} · ${esc(data.latestInstalled || "?")}`
        : t("Всегда последняя версия, обновляется сама при запуске лаунчера");
      list.innerHTML = rowHTML({ id: "latest", title: data.latestName, sub: latestSub, installed: data.latestInstalled != null, path: data.latestPath, disabled: v3off })
        + data.releases.map((r) => rowHTML({
          id: r.tag, title: r.tag,
          sub: [r.published ? fmtDate(r.published) : "", r.size ? fmtBytes(r.size) : ""].filter(Boolean).join(" · "),
          installed: !!r.installed, path: r.installed, disabled: v3off,
        })).join("");
      hydrateIcons(list);
    };

    const load = async (refresh = false) => {
      const kind = pmKind;
      data = null; render();
      try {
        const d = await invoke("proton_releases", { kind, refresh });
        if (kind === pmKind) { data = d; render(); }
      } catch (e) { if (kind === pmKind) { data = { error: String(e) }; render(); } }
    };

    list.onclick = async (e) => {
      const b = e.target.closest("[data-pm]");
      if (!b) return;
      const row = b.closest(".pm-row"), id = row.dataset.pmid, kind = pmKind, key = `${kind}:${id}`;
      const args = { kind, tag: id === "latest" ? null : id, latest: id === "latest" };
      if (b.dataset.pm === "cancel") { invoke("cancel_proton", args).catch(fail); return; }
      if (b.dataset.pm === "remove") {
        const ok = await confirmDialog({ icon: "delete", title: t("Удалить {0}?", [id === "latest" ? data.latestName : id]),
          text: esc(b.dataset.path), ok: t("Удалить"), danger: true });
        if (!ok) { protonManager(); return; }
        try { await invoke("remove_proton", { path: b.dataset.path }); snack(t("Удалено")); } catch (err) { fail(err); }
        protonManager();
        return;
      }
      protonJobs.set(key, 0);
      render();
      try {
        const r = await invoke("install_proton", args);
        snack(r.already ? `${r.tag} — у вас уже последняя версия` : `${r.tag} установлен`);
      } catch (err) { if (!/отменена/i.test(String(err))) fail(err); }
      protonJobs.delete(key);
      if (kind === pmKind && $("#dialog").open && $(".pm-list")) load(false);
      if (state.view === "settings") renderSettings();
    };

    $$(".pm-chips .chip", dlg).forEach((c) => (c.onclick = () => {
      pmKind = c.dataset.kind;
      $$(".pm-chips .chip", dlg).forEach((x) => x.classList.toggle("selected", x === c));
      load(false);
    }));
    $("#pm-refresh", dlg).onclick = () => load(true);
    load(false);
  });
}

listen("proton-progress", (e) => {
  const { kind, id, pct } = e.payload;
  protonJobs.set(`${kind}:${id}`, pct);
  const row = document.querySelector(`.pm-row[data-id="pm:${CSS.escape(kind)}:${CSS.escape(id)}"]`);
  if (!row) return;
  const bar = $(".progress", row);
  bar.hidden = false;
  bar.classList.remove("indet");
  $("i", bar).style.width = `${pct}%`;
});

let settingsQueue = Promise.resolve();
function saveSettings(patch) {
  settingsQueue = settingsQueue.then(async () => {
    try {
      const settings = { ...state.settings, ...patch };
      state.settings = await invoke("save_settings", { settings }) || settings;
      if ("autoUpdate" in patch) syncAutoUpdateSchedule();
      return true;
    } catch (error) {
      fail(error);
      if (state.view === "settings") await renderSettings();
      return false;
    }
  });
  return settingsQueue;
}

// Список языков: названия на своём языке, выбранный — сверху как есть.
function renderLangSelect(sel) {
  if (!sel) return;
  sel.innerHTML = Object.entries(I18N.LANGS)
    .filter(([code]) => I18N.hasLocale(code))
    .map(([code, name]) => `<option value="${code}" ${code === I18N.lang ? "selected" : ""}>${esc(name)}</option>`)
    .join("");
  sel.onchange = () => { if (sel.value !== I18N.lang) I18N.setLang(sel.value); };
  mdSelect(sel);
}

function renderThemeSettings() {
  const { mode, seed } = MD3Theme.get();
  $$("#set-theme button").forEach((b) => b.classList.toggle("on", b.dataset.v === mode));
  const box = $("#set-seed");
  const custom = !MD3Theme.PRESETS.some((p) => p.hex === seed);
  box.innerHTML = MD3Theme.PRESETS.map((p) => {
    const sch = MD3Theme.scheme(p.hex, document.documentElement.dataset.theme === "dark");
    return `<button class="swatch sl ${p.hex === seed ? "on" : ""}" data-seed="${p.hex}" title="${esc(p.name)}"
      style="--sw-a:${sch.primary};--sw-b:${sch["secondary-container"]};--sw-c:${sch["tertiary"]}">${icon("check")}</button>`;
  }).join("") + `<label class="swatch custom sl ${custom ? "on" : ""}" title="Свой цвет" style="${custom ? `--sw-a:${seed};--sw-b:${seed};--sw-c:${seed}` : ""}">
      ${icon(custom ? "check" : "tune")}<input type="color" value="${esc(seed)}"></label>`;
  $$("button[data-seed]", box).forEach((b) => (b.onclick = () => { MD3Theme.setSeed(b.dataset.seed); renderThemeSettings(); }));
  const inp = $("input[type=color]", box);
  inp.oninput = () => MD3Theme.setSeed(inp.value);
  inp.onchange = () => renderThemeSettings();
}

// ───────────── Инициализация ─────────────

function bind() {
  document.addEventListener("error", (e) => {
    if (e.target instanceof HTMLImageElement && e.target.closest(".cover")) e.target.remove();
  }, true);
  $$(".rail-item").forEach((b) => (b.onclick = () => go(b.dataset.view)));

  let timer;
  $("#search").oninput = (e) => { clearTimeout(timer); timer = setTimeout(() => { state.query = e.target.value; applyFilter(); }, 150); };
  $("#lib-search").oninput = e => { state.libraryQuery = e.target.value; renderLibrary(); };
  $$("#lib-filters .chip").forEach(chip => chip.onclick = () => {
    state.libraryFilter = chip.dataset.filter;
    $$("#lib-filters .chip").forEach(b => {
      b.classList.toggle("selected", b === chip);
      b.setAttribute("aria-pressed", String(b === chip));
    });
    renderLibrary();
    if (state.libraryFilter === "updates" && !state.versions && !state.checkingUpdates) checkUpdates();
  });
  $("#retry-save").onclick = () => showSaveError(true).catch(fail);
  $("#export-library").onclick = () => exportBackup(null,false);
  $("#lib-check-updates").onclick = () => checkUpdates(true);
  $("#refresh-catalog").onclick = (e) => { e.preventDefault(); loadCatalog(true).then(() => { loadPopular(true); checkUpdates(); }); };
  $$("#catalog-tabs .tab").forEach((t) => (t.onclick = () => switchCatalog(t.dataset.catalog)));
  const SORTS = { popular: "Популярные", new: "Новые", "size-desc": "Сначала большие", "size-asc": "Сначала маленькие", az: "По алфавиту" };
  const sortLabel = () => ($("#catalog-sort-label").textContent = SORTS[state.sort] || SORTS.popular);
  sortLabel();
  $("#catalog-sort").onclick = (e) => {
    e.stopPropagation();
    const btn = e.currentTarget;
    btn.classList.add("open");
    showMenu(btn, Object.entries(SORTS).map(([k, label]) => ({
      icon: k === state.sort ? "check" : "blank",
      label,
      selected: k === state.sort,
      run: () => { state.sort = k; localStorage.setItem("catalogSort", k); sortLabel(); applyFilter(); },
    })), () => btn.classList.remove("open"));
  };
  $$("#catalog-chips .chip").forEach((c) => (c.onclick = () => {
    $$("#catalog-chips .chip").forEach((x) => x.classList.toggle("selected", x === c));
    state.filter = c.dataset.filter; applyFilter();
    if (state.filter === "top" && !state.popular) snack("Загружаю рейтинг популярности…");
  }));
  $("#catalog-grid").onclick = (e) => {
    if (e.target.closest("[data-retry]")) return loadCatalog(true);
    const card = e.target.closest(".card");
    if (card) openCatalogGame(state.filtered[+card.dataset.idx]);
  };
  new IntersectionObserver((en) => {
    if (en[0].isIntersecting && state.shown < state.filtered.length) renderMore();
  }, { root: $("#catalog-content"), rootMargin: "600px" }).observe($("#catalog-sentinel"));

  $("#library-list").onclick = (e) => {
    if (e.target.closest("[data-empty-catalog]")) return go("catalog");
    const b = e.target.closest("[data-act]");
    const item = e.target.closest(".lib-item");
    if (b && item) { e.preventDefault(); e.stopPropagation(); onLibraryAction(item.dataset.id, b.dataset.act, b); }
  };
  $("#banner-start-steam").onclick = () => invoke("start_steam").then(() => {
    snack("Steam запускается…");
    setTimeout(async () => { state.system = await invoke("system_status"); renderLibrary(); }, 8000);
  }).catch(fail);

  $("#downloads-list").onclick = async (e) => {
    const b = e.target.closest("[data-dl]");
    const item = e.target.closest(".list-item");
    if (!b || !item) return;
    const id = item.dataset.id;
    try {
      if (b.dataset.dl === "error") {
        const message = state.downloads[id]?.error || state.library.find((g) => g.id === id)?.lastError;
        if (message) fail(message);
        return;
      }
      if (b.dataset.dl === "folder") return await invoke("open_dir", { id, which: "root" });
      if (b.dataset.dl === "pause") await invoke("pause_download", { id });
      if (b.dataset.dl === "resume") await invoke("resume_download", { id });
      if (b.dataset.dl === "remove") {
        const g = state.library.find((x) => x.id === id);
        return g && (g.updateFrom && g.previous ? rollbackGame(g) : removeGame(g));
      }
      await pollDownloads();
    } catch (err) { fail(err); }
  };

  $("#set-games-dir").onchange = (e) => saveSettings({ gamesDir: e.target.value });
  $("#browse-games-dir").onclick = async () => {
    if (!T) return;
    const dir = await T.dialog.open({ directory: true, defaultPath: state.settings?.gamesDir });
    if (dir) { $("#set-games-dir").value = dir; saveSettings({ gamesDir: dir }); }
  };
  $("#set-prefixes-dir").onchange = (e) => saveSettings({ prefixesDir: e.target.value.trim() || null });
  $("#browse-prefixes-dir").onclick = async () => {
    if (!T) return;
    const dir = await T.dialog.open({ directory: true, defaultPath: state.settings?.prefixesDir || state.settings?.gamesDir });
    if (dir) { $("#set-prefixes-dir").value = dir; saveSettings({ prefixesDir: dir }); }
  };
  $("#set-limit").onchange = (e) => saveSettings({ downloadLimitMbps: Math.max(0, parseInt(e.target.value) || 0) });
  $("#set-auto-update").onchange = e => saveSettings({ autoUpdate: e.target.checked });
  $("#set-parallel").onchange = e => {
    e.target.value = Math.min(6, Math.max(1, parseInt(e.target.value) || 1));
    saveSettings({parallelDownloads: +e.target.value});
  };
  $("#set-umu").onchange = (e) => saveSettings({ useUmu: e.target.checked });
  $("#set-overlay").onchange = (e) => saveSettings({ steamOverlay: e.target.checked });
  $("#open-pm").onclick = () => protonManager();
  $("#set-wayland").onchange = (e) => saveSettings({ wayland: e.target.checked });
  $("#set-log").onchange = (e) => saveSettings({ protonLog: e.target.checked });
  $("#set-proton").onchange = (e) => saveSettings({ proton: e.target.value || null });
  $$("#set-theme button").forEach((b) => (b.onclick = () => { MD3Theme.setMode(b.dataset.v); renderThemeSettings(); }));
  $("#open-wizard").onclick = () => Wizard.open();
  $$("[data-url]").forEach((a) => (a.onclick = (e) => { e.preventDefault(); invoke("open_url", { url: a.dataset.url }).catch(fail); }));

  listen("library-changed", () => refreshLibrary());
  listen("app-update-progress", (e) => {
    if (!appUpdateProgress) return;
    appUpdateProgress = e.payload;
    if (state.view === "downloads") renderDownloads();
  });
  $("#open-repo").onclick = () => invoke("open_url", { url: REPO_URL }).catch(fail);
  renderAppUpdate();
  listen("toast", (e) => snack(e.payload));
  listen("installer-exited", async (e) => {
    await refreshLibrary();
    const g = state.library.find((x) => x.id === e.payload);
    if (g) { snack("Установщик закрыт — выберите exe игры"); pickExe(g); }
  });
  listen("game-exited", () => refreshLibrary());
}

async function init() {
  hydrateIcons();
  bind();
  if (T) await invoke("ui_language", {lang:I18N.lang}).catch(fail);
  state.settings = await invoke("get_settings").catch(() => null);
  state.system = await invoke("system_status").catch(() => null);
  await refreshLibrary();
  loadCatalog(false);
  if (Wizard.shouldShow()) Wizard.open();
  invoke("app_version").then((v) => ($("#app-version").textContent = v)).catch(() => {});
  setTimeout(() => checkAppUpdate(false), 8000);
  // Автообновление: при старте лаунчера и каждые 5 минут (если включено в настройках).
  syncAutoUpdateSchedule();
  if (state.settings?.autoUpdate) setTimeout(() => checkUpdates(false, true), 3000);
  pollDownloads();
  setInterval(pollDownloads, 1000);
  if (location.hash.length > 1) go(location.hash.slice(1));
}

// ───────────── Мок для просмотра UI в обычном браузере (без Tauri) ─────────────

async function mockInvoke(cmd, args) {
  const demo = [
    { title: "Lethal Company", release: "Lethal Company v72 by Pioneer", magnet: "", infoHash: "a1", fileSize: "1.1 GB", uploadDate: new Date().toISOString(), installKind: 2, addons: [], articleUrl: "https://freetp.org/po-seti/5458-x.html" },
    { title: "7 Days To Die", release: "7 Days To Die v3.3.0 (b18) by Pioneer", magnet: "", infoHash: "b2", fileSize: "16.4 GB", uploadDate: "2026-10-01T10:00:00", installKind: 1, addons: [{ title: "7_Days_To_Die_Multiplayer-Fix-Online-v1.4" }], articleUrl: "https://freetp.org/po-seti/749-x.html" },
    { title: "Abiotic Factor", release: "Abiotic Factor v1.4.0 by Pioneer", magnet: "", infoHash: "c3", fileSize: "3.6 GB", uploadDate: "2026-09-12T10:00:00", installKind: 1, addons: [], articleUrl: null },
    { title: "Phasmophobia", release: "Phasmophobia v0.13", magnet: "", infoHash: "d4", fileSize: "18.2 GB", uploadDate: "2026-08-02T10:00:00", installKind: 0, addons: [], articleUrl: null },
  ];
  const lib = [{ id: "lethal", title: "Lethal Company", release: "v72 by Pioneer", infoHash: "a1", status: "installed", dir: "~/Games/OnlineFix-Launcher/lethal", exe: "/x/Lethal Company.exe", spacewar: true, playtimeSecs: 7300, addedAt: 1, launchArgs: "", env: "", dllOverrides: "", addons: [], installKind: 2 },
    { id: "sched", title: "Schedule I", release: "v0.4.1 by Pioneer", infoHash: "c3", status: "installed", dir: "~/Games/OnlineFix-Launcher/sched", exe: "/x/Schedule I.exe", spacewar: true, addedAt: 3, launchArgs: "", env: "", dllOverrides: "", installKind: 1, addons: [{ title: "Schedule I Multiplayer Fix" }], addonsApplied: true, addonApplied: "Schedule-I-Multiplayer-Fix-Online-v1.2.exe" },
    { id: "7dtd", title: "7 Days To Die", release: "v3.3.0 (b18) by Pioneer", infoHash: "b2", status: "downloading", dir: "~/Games/OnlineFix-Launcher/7dtd", spacewar: true, addedAt: 2, addons: [] }];
  switch (cmd) {
    case "get_catalog":
      if (args?.catalog === "onlinefix") return { origin: "hydralinks.cloud (оригинал)", newest: "2026-11-17T01:34:44Z", entries: [
        { title: "PEAK", release: "PEAK 1.10.a", magnet: "", infoHash: "e5", fileSize: "1.2 GB", uploadDate: "2026-11-10T10:00:00", installKind: 2, addons: [], source: "onlinefix" },
        { title: "Lethal Company", release: "Lethal Company 72", magnet: "", infoHash: "e6", fileSize: "1.1 GB", uploadDate: "2026-10-10T10:00:00", installKind: 2, addons: [], source: "onlinefix" },
        { title: "ELDEN RING NIGHTREIGN", release: "ELDEN RING NIGHTREIGN 1.01.4", magnet: "", infoHash: "e7", fileSize: "21.9 GB", uploadDate: "2026-09-10T10:00:00", installKind: 2, addons: [], source: "onlinefix" }] };
      return { origin: "GitLab · BadKiko/freetp-hydra-link", newest: demo[0].uploadDate, entries: demo };
    case "library": return mockInvoke.games ??= lib;
    case "update_game": {
      const game = mockInvoke.games?.find(x => x.id === args.id);
      if (game) Object.assign(game, args.patch);
      return null;
    }
    case "running_games": return [];
    case "downloads": return [{ id: "7dtd", state: "live", progressBytes: 6.2e9, totalBytes: 17.6e9, speedBps: 12.4e6, etaSecs: 920 }];
    case "get_settings": return { gamesDir: "~/Games/OnlineFix-Launcher", source: "arachnel", proton: null, useUmu: false, downloadLimitMbps: 0, protonLog: false, prefixesDir: null, autoUpdate: false };
    case "proton_releases": return { kind: args?.kind, title: "GE-Proton", latestName: "GE-Proton Latest", latestInstalled: "GE-Proton11-12", latestPath: "~/.steam/root/compatibilitytools.d/GE-Proton Latest",
      releases: [["GE-Proton11-12", "2026-11-10", 0], ["GE-Proton11-11", "2026-10-28", 1], ["GE-Proton11-10", "2026-10-12", 0], ["GE-Proton10-25", "2026-09-30", 1], ["GE-Proton10-24", "2026-09-14", 0]]
        .map(([tag, d, inst]) => ({ tag, published: d, size: 512e6, installed: inst ? `~/.steam/root/compatibilitytools.d/${tag}` : null })) };
    case "list_protons": return [{ name: "GE-Proton10-25", path: "" }, { name: "GE-Proton10-9", path: "" }, { name: "proton-cachyos-11.0-20261015-slr-x86_64", path: "" }, { name: "proton-cachyos-11.0-20261015-slr-x86_64_v3", path: "" }, { name: "Proton - Experimental", path: "" }];
    case "system_status": return { platform: "linux", steamRoot: "~/.local/share/Steam", steamRunning: false, umu: false, protons: 1, geProton: false, cpuV3: true, archiver: "/usr/bin/7z", unrar: false, steamFlatpak: false, distro: "ubuntu", distroLike: "debian" };
    case "dir_info": return { fs: /mnt/.test(args.path) ? "fuseblk" : "ext4", unsuitable: /mnt/.test(args.path), freeBytes: 412e9 };
    case "cover": return null;
    case "popular": return [2266, 6618, 749, 5458];
    case "check_updates": return { total: lib.length, updates: [
      { id: "lethal", kind: "game", entry: { title: "Lethal Company", release: "Lethal Company v73 by Pioneer", magnet: "", infoHash: "a9", fileSize: "1.2 GB", uploadDate: "2026-11-20T10:00:00", installKind: 2, addons: [], source: "freetp" } },
      { id: "sched", kind: "fix", fixTitle: "Schedule-I-Multiplayer-Fix-Online-v1.3.exe" }],
      current: lib.filter((g) => !["lethal"].includes(g.id)).slice(0, -1).map((g) => g.id), missing: lib.slice(-1).map((g) => g.id) };
    case "find_executables": return ["/home/user/Games/OnlineFix-Launcher/7dtd/download/7DaysToDie.exe"];
    default: return null;
  }
}

init();
