"use strict";
(() => {
  /* ---------- Связь с Rust ---------- */
  const tauri = window.__TAURI__ || null;
  const invoke = (command, args) => tauri
    ? tauri.core.invoke(command, args)
    : Promise.reject(new Error("Доступно только в приложении"));

  const MODRINTH = "https://api.modrinth.com/v2";
  const MANIFEST = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
  const SERVER_STATUS = "https://api.mcstatus.io/v2/status/java/";
  const STORE_KEY = "launcher-state";
  const LOADERS = { vanilla: "Без загрузчика", fabric: "Fabric", forge: "Forge", neoforge: "NeoForge", quilt: "Quilt" };
  const TYPES = { modpack: "Сборки", mod: "Моды", resourcepack: "Ресурспаки", shader: "Шейдеры" };
  const TYPE_ONE = { mod: "Мод", resourcepack: "Ресурспак", shader: "Шейдер" };

  const state = {
    accounts: [{ id: "default", name: "Player" }],
    accountId: "default",
    instances: [],
    instanceId: null,
    servers: [],
    settings: { memory: 4, animateBackground: true, background: null }
  };

  /* ---------- Помощники ---------- */
  const $ = id => document.getElementById(id);
  const uid = () => crypto.randomUUID().slice(0, 13);
  const errorText = e => typeof e === "string" ? e : (e && e.message) || "Неизвестная ошибка";
  const account = () => state.accounts.find(a => a.id === state.accountId) || state.accounts[0];
  const instance = () => state.instances.find(i => i.id === state.instanceId) || state.instances[0] || null;
  const describe = i => `${i.version}, ${LOADERS[i.loader] || i.loader}`;

  // Создаёт элемент. Текст всегда вставляется как текст, не как HTML.
  function h(tag, props = {}, ...children) {
    const el = document.createElement(tag);
    for (const [key, value] of Object.entries(props)) {
      if (value === null || value === undefined || value === false) continue;
      if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
      else if (key === "class") el.className = value;
      else if (key in el && typeof value !== "string") el[key] = value;
      else if (key === "value") el.value = value;
      else el.setAttribute(key, value === true ? "" : value);
    }
    el.append(...children.flat().filter(c => c !== null && c !== undefined && c !== false));
    return el;
  }

  const ICONS = {
    download: ["M8 2v8M4.5 7 8 10.5 11.5 7M2.5 14h11"],
    check: ["m3 8 3.5 3.5L13 5"],
    link: ["M9 2h5v5M14 2 7 9M12 9v5H2V4h5"],
    trash: ["M3 4.5h10M6 4V2h4v2M4.5 4.5l.5 9h6l.5-9"],
    chevron: ["m4 6 4 4 4-4"],
    left: ["m10 3-5 5 5 5"],
    right: ["m6 3 5 5-5 5"]
  };
  function svg(name) {
    const ns = "http://www.w3.org/2000/svg", el = document.createElementNS(ns, "svg");
    el.setAttribute("viewBox", "0 0 16 16");
    el.setAttribute("aria-hidden", "true");
    for (const d of ICONS[name]) {
      const path = document.createElementNS(ns, "path");
      path.setAttribute("d", d);
      el.append(path);
    }
    return el;
  }

  function toast(text, bad = false) {
    const el = h("div", { class: bad ? "toast bad" : "toast" }, text);
    $("toasts").append(el);
    while ($("toasts").children.length > 3) $("toasts").firstChild.remove();
    setTimeout(() => el.remove(), 5200);
  }

  const compact = n => {
    const fmt = v => v.toFixed(v < 10 ? 1 : 0).replace(".", ",").replace(",0", "");
    return n >= 1e6 ? `${fmt(n / 1e6)} млн` : n >= 1e3 ? `${fmt(n / 1e3)} тыс.` : String(n);
  };

  async function getJson(url) {
    const response = await fetch(url, { signal: AbortSignal.timeout(15000) });
    if (!response.ok) throw new Error(`Сервер ответил ${response.status}`);
    return response.json();
  }

  /* ---------- Сохранение ---------- */
  let saveTimer = 0;
  function save() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(async () => {
      try {
        if (tauri) await invoke("save_state", { state });
        else localStorage.setItem(STORE_KEY, JSON.stringify(state));
      } catch (e) {
        toast(errorText(e), true);
      }
    }, 120);
  }

  async function load() {
    try {
      const saved = tauri ? await invoke("load_state") : JSON.parse(localStorage.getItem(STORE_KEY) || "null");
      if (!saved || typeof saved !== "object") return;
      for (const key of ["accounts", "instances", "servers"]) if (Array.isArray(saved[key])) state[key] = saved[key];
      if (!state.accounts.length) state.accounts = [{ id: "default", name: "Player" }];
      state.accountId = saved.accountId || state.accounts[0].id;
      state.instanceId = saved.instanceId || null;
      Object.assign(state.settings, saved.settings);
    } catch (e) {
      toast(errorText(e), true);
    }
  }

  /* ---------- Пиксельные иконки ---------- */
  const PALETTE = {
    k: "#0d0e10", r: "#3b7bf0", R: "#2454b0", w: "#e6ded0", W: "#bdb3a2", b: "#8fd0ff", d: "#7a4a28", D: "#5a341b",
    s: "#d0d4da", m: "#8b919b", n: "#3a3f4a", N: "#555c6b", g: "#6fdc5a", y: "#ffc845", o: "#c98a4b", O: "#a86d36",
    f: "#e0a987", F: "#c48a68", h: "#5a3822", a: "#e08a33", e: "#ffffff", p: "#4a5fd0", G: "#4d9a46"
  };
  const SPRITES = {
    home: ["     kk     ", "    krrk    ", "   krrrrk   ", "  krrrrrRk  ", " krrrrrrRRk ", "kRRRRRRRRRRk", " kwwwwwwwWk ", " kwbbwwddWk ", " kwbbwwddWk ", " kwwwwwdDWk ", " kWWWWWddWk ", " kkkkkkkkkk "],
    installs: [" kkkkkkkkk  ", "kssssssssmk ", "kssssssssmmk", "kmmmmmmmmmk ", " kkkkodkkk  ", "    kodk    ", "    kodk    ", "    kodk    ", "    kodk    ", "    kodk    ", "    kddk    ", "     kk     "],
    servers: ["kkkkkkkkkkkk", "kNNNNNNNNNNk", "kNgNyNnnnnNk", "knnnnnnnnnnk", "kkkkkkkkkkkk", "kNNNNNNNNNNk", "kNgNgNnnnnNk", "knnnnnnnnnnk", "kkkkkkkkkkkk", "kNNNNNNNNNNk", "kNrNgNnnnnNk", "kkkkkkkkkkkk"],
    catalog: ["kkkkkkkkkkkk", "koooooooooOk", "koOOOOOOOOOk", "kkkkkssskkkk", "kooooskoooOk", "koooossoooOk", "kooooooooOOk", "koOooooooOOk", "kooooooOoOOk", "kooooooooOOk", "kOOOOOOOOOOk", "kkkkkkkkkkkk"],
    coop: ["   kkkkkk   ", "   khhhhk   ", "   khffhk   ", "   kefpek   ", "   kffFfk   ", "kkkkkkkkkkkk", "kaaaakkGGGGk", "kaffakkGGGGk", "kkffkkkkGGkk", "kffffkkGkkGk", "kfFFfkkGkkGk", "kkkkkkkkkkkk"],
    accounts: [" kkkkkkkkkk ", " khhhhhhhhk ", " khhhhhhhhk ", " khhffffhhk ", " khffffffhk ", " kffffffffk ", " keepffpeek ", " kffFFFFffk ", " kffhFFhffk ", " kfhhhhhhfk ", " kffhhhhffk ", " kkkkkkkkkk "],
    settings: ["    kkkk    ", " kk kssk kk ", "kssssssssssk", "kssssssssssk", " kssskksssk ", "ksssk  ksssk", "ksmmk  kmmmk", " kmmmkkmmmk ", "kmmmmmmmmmmk", "kmmkmmmmkmmk", " kk kmmk kk ", "    kkkk    "]
  };
  function sprite(name) {
    const canvas = h("canvas", { width: 12, height: 12, "aria-hidden": "true" }), g = canvas.getContext("2d");
    SPRITES[name].forEach((line, y) => [...line].forEach((c, x) => {
      if (!PALETTE[c]) return;
      g.fillStyle = PALETTE[c];
      g.fillRect(x, y, 1, 1);
    }));
    return canvas;
  }

  // Изометрический блок: верх и две боковые грани с разной текстурой.
  const BLOCKS = {
    vanilla: [["#70b23e", "#62a234", "#7ec24a"], ["#7a5436", "#6c492e", "#865e3e"]],
    fabric: [["#e3d6b4", "#d3c49d", "#efe5ca"], ["#c0ae84", "#b19f76", "#cfbe95"]],
    forge: [["#5f6b7d", "#525d6e", "#6e7b8e"], ["#3b4453", "#333b49", "#465061"]],
    neoforge: [["#ec9448", "#dd8338", "#f7a65f"], ["#a95f27", "#98531f", "#bb6d32"]],
    quilt: [["#b070dc", "#a05fce", "#c287ea"], ["#6a3c95", "#5d3286", "#7947a6"]]
  };
  function paintBlock(canvas, kind) {
    const g = canvas.getContext("2d"), s = canvas.width / 44, [top, side] = BLOCKS[kind] || BLOCKS.vanilla;
    let seed = 7;
    const pick = list => list[(seed = (seed * 1103515245 + 12345) & 0x7fffffff) % 97 % list.length];
    const face = (a, b, c, d, e, f, light, colors, cap) => {
      g.setTransform(a * s, b * s, c * s, d * s, e * s, f * s);
      for (let y = 0; y < 8; y++) for (let x = 0; x < 8; x++) {
        g.fillStyle = pick(cap && y < 2 + (x % 3 === 1) ? cap : colors);
        g.fillRect(x, y, 1.06, 1.06);
      }
      g.fillStyle = `rgba(0,0,0,${light})`;
      g.fillRect(0, 0, 8.05, 8.05);
    };
    face(2.5, 1.25, -2.5, 1.25, 22, 1, 0, top);
    face(2.5, 1.25, 0, 2.6, 2, 11, 0.12, side, top);
    face(2.5, -1.25, 0, 2.6, 22, 21, 0.38, side, top);
    g.setTransform(1, 0, 0, 1, 0, 0);
  }
  function blockIcon(kind) {
    const canvas = h("canvas", { class: "ico cube", width: 88, height: 88, "aria-hidden": "true" });
    paintBlock(canvas, kind);
    return canvas;
  }
  function picture(src, kind, className = "ico") {
    if (!src) return blockIcon(kind);
    return h("img", { class: className, src, alt: "", loading: "lazy", onerror: e => e.target.replaceWith(blockIcon(kind)) });
  }

  /* ---------- Скины ---------- */
  const skins = new Map();
  const loadImage = src => new Promise((resolve, reject) => {
    const img = new Image();
    img.crossOrigin = "anonymous";
    const timer = setTimeout(() => reject(new Error("Скин не загрузился")), 9000);
    img.onload = () => { clearTimeout(timer); resolve(img); };
    img.onerror = () => { clearTimeout(timer); reject(new Error("Скин не загрузился")); };
    img.src = src;
  });

  // Запасной скин, если сети нет.
  function plainSkin() {
    const c = h("canvas", { width: 64, height: 64 }), g = c.getContext("2d");
    const box = (color, ...rects) => { g.fillStyle = color; for (const r of rects) g.fillRect(...r); };
    box("#d9a07c", [0, 0, 32, 16], [40, 16, 16, 16], [32, 48, 16, 16]);
    box("#4b2f1d", [8, 0, 8, 8], [0, 8, 8, 4], [8, 8, 8, 2], [16, 8, 16, 5]);
    box("#ffffff", [9, 12, 1, 1], [14, 12, 1, 1]);
    box("#3b57c4", [10, 12, 1, 1], [13, 12, 1, 1]);
    box("#8a5a41", [11, 14, 2, 1]);
    box("#2f6fed", [16, 16, 24, 16], [40, 16, 16, 8], [32, 48, 16, 8]);
    box("#2b2f3a", [0, 16, 16, 16], [16, 48, 16, 16]);
    box("#6b7180", [0, 28, 16, 4], [16, 60, 16, 4]);
    return c;
  }
  function getSkin(name) {
    const key = name.toLowerCase();
    if (!skins.has(key)) {
      const nick = encodeURIComponent(name);
      skins.set(key, loadImage(`https://mc-heads.net/skin/${nick}`)
        .catch(() => loadImage(`https://minotar.net/skin/${nick}`))
        .catch(() => { skins.delete(key); return plainSkin(); }));
    }
    return skins.get(key);
  }
  async function paintHead(canvas, name) {
    canvas.dataset.name = name;
    const skin = await getSkin(name);
    if (canvas.dataset.name !== name) return;
    const g = canvas.getContext("2d");
    g.clearRect(0, 0, 8, 8);
    g.drawImage(skin, 8, 8, 8, 8, 0, 0, 8, 8);
    g.drawImage(skin, 40, 8, 8, 8, 0, 0, 8, 8);
  }

  let viewer = null;
  function createViewer() {
    const canvas = $("skin-canvas");
    if (!window.skinview3d) return;
    try {
      viewer = new skinview3d.SkinViewer({ canvas, width: 300, height: 300, pixelRatio: "match-device" });
      viewer.fov = 32;
      viewer.zoom = 0.86;
      viewer.autoRotate = true;
      viewer.autoRotateSpeed = 0.7;
      viewer.controls.enableZoom = false;
      viewer.controls.enablePan = false;
      viewer.globalLight.intensity = 2.5;
      viewer.cameraLight.intensity = 0.9;
      viewer.animation = new skinview3d.IdleAnimation();
      if (matchMedia("(prefers-reduced-motion: reduce)").matches) viewer.autoRotate = false;
      new ResizeObserver(() => {
        const box = canvas.parentElement.getBoundingClientRect();
        const height = Math.floor(box.height - $("name-tag").offsetHeight);
        if (box.width > 0 && height > 20) viewer.setSize(Math.floor(box.width), height);
      }).observe(canvas.parentElement);
    } catch (e) {
      console.warn("3D-скин недоступен:", e);
      viewer = null;
      canvas.replaceWith(h("canvas", { id: "skin-canvas", "aria-label": "Скин игрока" }));
    }
  }
  // Плоская фигурка, если 3D-библиотека или WebGL недоступны.
  function flatSkin(skin) {
    const canvas = $("skin-canvas");
    canvas.className = "flat";
    canvas.width = 16; canvas.height = 32;
    const g = canvas.getContext("2d");
    const old = skin.height === 32;
    g.drawImage(skin, 8, 8, 8, 8, 4, 0, 8, 8);
    g.drawImage(skin, 40, 8, 8, 8, 4, 0, 8, 8);
    g.drawImage(skin, 20, 20, 8, 12, 4, 8, 8, 12);
    g.drawImage(skin, 44, 20, 4, 12, 0, 8, 4, 12);
    g.drawImage(skin, old ? 44 : 36, old ? 20 : 52, 4, 12, 12, 8, 4, 12);
    g.drawImage(skin, 4, 20, 4, 12, 4, 20, 4, 12);
    g.drawImage(skin, old ? 4 : 20, old ? 20 : 52, 4, 12, 8, 20, 4, 12);
  }
  async function showPlayer() {
    const { name } = account();
    $("player-name").textContent = name;
    $("name-tag").textContent = name;
    paintHead($("player-head"), name);
    const skin = await getSkin(name);
    if (account().name !== name) return;
    if (viewer) viewer.loadSkin(skin, { model: "auto-detect" });
    else flatSkin(skin);
  }

  /* ---------- Фон ---------- */
  let valley = null;
  async function showBackground() {
    const box = $("hero-bg"), custom = state.settings.background;
    box.classList.toggle("pan", state.settings.animateBackground);
    if (custom) {
      const img = h("img", { alt: "", src: custom });
      box.replaceChildren(img);
      requestAnimationFrame(() => img.classList.add("ready"));
      return;
    }
    try {
      valley = valley || LauncherBackground.renderValley();
      const canvas = await valley;
      if (state.settings.background) return;
      box.replaceChildren(canvas);
      requestAnimationFrame(() => canvas.classList.add("ready"));
    } catch (e) {
      console.warn("Фон не отрисован, остаётся градиент:", e);
    }
  }
  async function pickBackground(file) {
    const url = URL.createObjectURL(file);
    try {
      const img = await loadImage(url);
      const k = Math.min(1, 1920 / img.width, 1200 / img.height);
      const c = h("canvas", { width: Math.round(img.width * k), height: Math.round(img.height * k) });
      c.getContext("2d").drawImage(img, 0, 0, c.width, c.height);
      state.settings.background = c.toDataURL("image/jpeg", 0.85);
      save();
      showBackground();
      toast("Фон обновлён");
      if (route === "settings") renderPage();
    } catch {
      toast("Не получилось открыть картинку. Подойдут PNG, JPEG и WebP.", true);
    } finally {
      URL.revokeObjectURL(url);
    }
  }

  /* ---------- Всплывающие меню и окна ---------- */
  const popover = $("popover");
  let popAnchor = null;
  function closePopover() {
    popover.hidden = true;
    popAnchor?.setAttribute("aria-expanded", "false");
    popAnchor = null;
  }
  function openPopover(anchor, items, up = false) {
    if (popAnchor === anchor) return closePopover();
    closePopover();
    popAnchor = anchor;
    anchor.setAttribute("aria-expanded", "true");
    popover.replaceChildren(...items.map(item => h("button", {
      class: item.on ? "pop-item on" : "pop-item",
      onclick: () => { closePopover(); item.run(); }
    }, item.icon, h("span", {}, item.label), item.note && h("small", {}, item.note))));
    popover.hidden = false;
    const r = anchor.getBoundingClientRect();
    popover.style.width = `${Math.max(r.width, 220)}px`;
    popover.style.left = `${r.left}px`;
    popover.style.top = up ? "auto" : `${r.bottom + 4}px`;
    popover.style.bottom = up ? `${innerHeight - r.top + 4}px` : "auto";
    popover.querySelector("button")?.focus();
  }
  document.addEventListener("pointerdown", e => {
    if (!popover.hidden && !popover.contains(e.target) && !popAnchor?.contains(e.target)) closePopover();
  });
  addEventListener("resize", closePopover);

  let modalReturn = null;
  function closeModal() {
    $("modal").hidden = true;
    $("modal").replaceChildren();
    modalReturn?.focus();
  }
  // onSubmit возвращает текст ошибки или ничего, если всё хорошо.
  function openModal(title, fields, submitLabel, onSubmit, danger = false) {
    modalReturn = document.activeElement;
    const error = h("p", { class: "error", role: "alert" });
    const form = h("form", {
      onsubmit: e => {
        e.preventDefault();
        const problem = onSubmit();
        if (problem) error.textContent = problem; else closeModal();
      }
    }, fields, error, h("div", { class: "actions" },
      h("button", { type: "button", class: "btn", onclick: closeModal }, "Отмена"),
      h("button", { type: "submit", class: danger ? "btn danger" : "btn primary" }, submitLabel)));
    $("modal").replaceChildren(h("div", { class: "modal", role: "dialog", "aria-modal": "true", "aria-label": title }, h("h2", {}, title), form));
    $("modal").hidden = false;
    (form.querySelector("input, select") || form.querySelector("[type=submit]")).focus();
  }
  $("modal").addEventListener("pointerdown", e => { if (e.target === $("modal")) closeModal(); });
  document.addEventListener("keydown", e => {
    if (e.key === "Escape") { closePopover(); if (!$("modal").hidden) closeModal(); }
    if (e.key === "Tab" && !$("modal").hidden) {
      const list = [...$("modal").querySelectorAll("button, input, select")].filter(el => !el.disabled);
      const first = list[0], last = list[list.length - 1];
      if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
    }
  });

  /* ---------- Версии и установки ---------- */
  let versionsPromise = null;
  function getVersions() {
    versionsPromise = versionsPromise || getJson(MANIFEST).catch(e => { versionsPromise = null; throw e; });
    return versionsPromise;
  }

  function selectInstance(id) {
    state.instanceId = id;
    save();
    renderDock();
    if (route === "installs") renderPage();
  }

  async function editInstance(current = null) {
    let manifest;
    try { manifest = await getVersions(); }
    catch { return toast("Не удалось получить список версий. Проверьте интернет.", true); }
    const name = h("input", { class: "field", maxlength: "48", placeholder: "Например, Выживание", value: current?.name || "" });
    const version = h("select", { class: "field" });
    const snapshots = h("input", { type: "checkbox" });
    const loader = h("select", { class: "field" }, Object.entries(LOADERS).map(([id, label]) => h("option", { value: id }, label)));
    const fill = () => {
      const keep = version.value || current?.version || manifest.latest.release;
      const list = manifest.versions.filter(v => v.type === "release" || (snapshots.checked && v.type === "snapshot")).map(v => v.id);
      if (!list.includes(keep) && current) list.unshift(keep);
      version.replaceChildren(...list.map(v => h("option", { value: v }, v)));
      version.value = list.includes(keep) ? keep : list[0];
    };
    snapshots.addEventListener("change", fill);
    fill();
    loader.value = current?.loader || "vanilla";
    openModal(current ? "Изменить сборку" : "Новая сборка", [
      h("label", {}, "Название", name),
      h("label", {}, "Версия Minecraft", version),
      h("label", { class: "check" }, snapshots, "Показывать снапшоты"),
      h("label", {}, "Загрузчик модов", loader)
    ], current ? "Сохранить" : "Создать", () => {
      const data = { name: name.value.trim() || `Minecraft ${version.value}`, version: version.value, loader: loader.value };
      if (current) Object.assign(current, data);
      else {
        const created = { id: uid(), icon: null, projectId: null, content: [], ...data };
        state.instances.push(created);
        state.instanceId = created.id;
      }
      save(); renderDock(); renderPage();
    });
  }

  function removeInstance(item) {
    openModal(`Убрать «${item.name}»?`, [
      h("p", { class: "muted" }, "Сборка исчезнет из списка. Её папка с файлами на диске останется.")
    ], "Убрать", () => {
      state.instances = state.instances.filter(i => i !== item);
      if (state.instanceId === item.id) state.instanceId = state.instances[0]?.id || null;
      save(); renderDock(); renderPage(); refreshInstallButtons();
    }, true);
  }

  const openFolder = id => invoke("open_folder", { instanceId: id || null }).catch(e => toast(errorText(e), true));

  function openInstanceMenu(anchor) {
    openPopover(anchor, [
      ...state.instances.map(i => ({ label: i.name, note: i.version, icon: picture(i.icon, i.loader), on: i === instance(), run: () => selectInstance(i.id) })),
      { label: "Новая сборка…", run: () => editInstance() }
    ], true);
  }

  function renderDock() {
    const current = instance();
    $("instance-picker").replaceChildren(
      current ? picture(current.icon, current.loader) : blockIcon("vanilla"),
      h("span", { class: "picker-text" },
        h("strong", {}, current ? current.name : "Сборок нет"),
        h("small", {}, current ? describe(current) : "Создайте первую")),
      svg("chevron"));
    $("tool-edit").disabled = $("tool-folder").disabled = !current;
  }

  /* ---------- Кнопка «Играть» ---------- */
  let launching = false;
  const play = $("play");
  function setPlay(label, sub = "", percent = null) {
    $("play-label").textContent = label;
    $("play-sub").textContent = sub;
    $("play-fill").style.transform = `scaleX(${(percent || 0) / 100})`;
    play.classList.toggle("busy", percent !== null);
  }
  let demoCancelled = false;
  async function demoLaunch(report) {
    demoCancelled = false;
    for (let p = 0; p <= 100; p++) {
      if (demoCancelled) return false;
      report({ percent: p, stage: p < 10 ? "Проверка сборки" : p < 40 ? "Библиотеки (демо)" : p < 90 ? "Ресурсы игры (демо)" : "Подготовка запуска (демо)" });
      await new Promise(r => setTimeout(r, 35));
    }
    return true;
  }
  let anticrashEventsReady = false;
  function ensureAnticrashEvents() {
    if (anticrashEventsReady || !tauri?.event) return;
    anticrashEventsReady = true;
    tauri.event.listen("prelaunch-warning", ev => {
      if (ev?.payload) toast(String(ev.payload), true);
    });
    tauri.event.listen("crash-detected", ev => {
      const info = ev?.payload;
      if (!info) return;
      const body = [
        h("div", { class: "crash-box" },
          h("span", { class: "crash-badge" }, info.category || `Код выхода ${info.exit_code}`),
          h("strong", {}, info.summary || "Процесс Minecraft завершился с ошибкой."),
          h("p", { class: "muted" }, info.advice || ""),
          info.culprit_file && h("p", {}, `Проблемный файл: ${info.culprit_file}`),
          info.report_file && h("p", { class: "muted" }, `Отчёт: crash-reports/${info.report_file}`),
          h("pre", { class: "cloud-console" }, info.excerpt || "Лог пуст."),
          h("button", { type: "button", class: "btn", onclick: () => copyDiagnostics(info.instance_id, info.excerpt || "") }, "Скопировать диагностику для техподдержки"))
      ];
      if (info.culprit_file) {
        openModal("Анализ краша", body, "Отключить проблемный мод в 1 клик", async () => {
          try {
            const renamed = await invoke("toggle_instance_mod", {
              instanceId: info.instance_id,
              fileName: info.culprit_file
            });
            toast(`Мод отключён: ${renamed}`);
          } catch (e) {
            toast(errorText(e), true);
            return false;
          }
        });
      } else {
        openModal("Анализ краша", body, "Понятно", () => {});
      }
    });
  }
  ensureAnticrashEvents();

    async function launch() {
    if (launching) {
      if (tauri) invoke("cancel_launch").catch(e => toast(errorText(e), true));
      else demoCancelled = true;
      return;
    }
    const target = instance();
    if (!target) return editInstance();
    launching = true;
    const report = ({ stage, percent }) => setPlay(`${percent}%`, stage, percent);
    play.title = "Нажмите, чтобы отменить";
    try {
      let finished;
      if (tauri) {
        const activeAcc = account();
        const channel = new tauri.core.Channel();
        channel.onmessage = report;
        const unlisten = tauri.event
          ? await tauri.event.listen("launch-progress", ev => ev?.payload && report(ev.payload))
          : () => {};
        try {
          finished = await invoke("launch_instance", {
            instanceId: target.id,
            version: target.version,
            loader: target.loader,
            memoryGb: state.settings.memory,
            playerName: activeAcc.name,
            uuid: activeAcc.uuid || null,
            accessToken: activeAcc.accessToken || null,
            elyby: Boolean(activeAcc.elyby),
            onProgress: channel
          });
        } finally {
          unlisten();
        }
      } else finished = await demoLaunch(report);
      toast(finished ? `Minecraft ${target.version} запущен` : "Запуск отменён");
    } catch (e) {
      toast(errorText(e), true);
    } finally {
      launching = false;
      play.title = "";
      setPlay("ИГРАТЬ");
    }
  }

  /* ---------- Modrinth ---------- */
  const cache = new Map();
  function searchProjects({ type, query = "", sort = "downloads", version = "", loader = "", offset = 0, limit = 20 }) {
    const facets = [[`project_type:${type}`]];
    if (version) facets.push([`versions:${version}`]);
    if (loader) facets.push([`categories:${loader}`]);
    const url = `${MODRINTH}/search?${new URLSearchParams({ query, index: sort, offset, limit, facets: JSON.stringify(facets) })}`;
    if (!cache.has(url)) cache.set(url, getJson(url).catch(e => { cache.delete(url); throw e; }));
    return cache.get(url);
  }
  const loaderOf = hit => Object.keys(LOADERS).find(id => (hit.categories || []).includes(id)) || null;
  const releaseOf = hit => (hit.versions || []).filter(v => /^\d+(\.\d+)+$/.test(v)).pop() || (hit.versions || []).slice(-1)[0] || "";
  const LABELS = {
    adventure: "Приключения", optimization: "Оптимизация", multiplayer: "Мультиплеер", technology: "Техника", magic: "Магия",
    quests: "Квесты", challenging: "Хардкор", lightweight: "Лёгкая", "kitchen-sink": "Всё сразу", combat: "Бой", library: "Библиотека",
    utility: "Утилиты", decoration: "Декор", mobs: "Мобы", worldgen: "Генерация", equipment: "Снаряжение", food: "Еда",
    storage: "Хранение", transportation: "Транспорт", management: "Управление", social: "Общение", economy: "Экономика",
    "game-mechanics": "Механики", minigame: "Мини-игры", cursed: "Странное"
  };
  function tagsOf(hit, max = 2) {
    const tags = [];
    const loader = loaderOf(hit);
    if (loader) tags.push(LOADERS[loader]);
    for (const c of hit.display_categories || []) if (LABELS[c]) tags.push(LABELS[c]);
    return tags.slice(0, max);
  }

  const isAdded = hit => hit.project_type === "modpack"
    ? state.instances.some(i => i.projectId === hit.project_id)
    : Boolean(instance()?.content?.some(c => c.projectId === hit.project_id));

  async function installProject(hit) {
    if (isAdded(hit)) return;
    if (hit.project_type === "modpack") {
      const created = {
        id: uid(), name: hit.title, icon: hit.icon_url || null, projectId: hit.project_id,
        version: releaseOf(hit), loader: loaderOf(hit) || "vanilla", content: []
      };
      state.instances.push(created);
      state.instanceId = created.id;
      save(); renderDock(); refreshInstallButtons();
      if (tauri) {
        toast(`Скачивание сборки «${hit.title}»…`);
        try {
          const res = await invoke("install_modrinth_project", {
            projectId: hit.project_id,
            instanceId: created.id,
            mcVersion: created.version || null,
            loader: created.loader || null
          });
          if (res.version) created.version = res.version;
          if (res.loader) created.loader = res.loader;
          save(); renderDock();
          toast(res.message);
        } catch (e) {
          toast(errorText(e), true);
        }
      } else {
        toast(`«${hit.title}» добавлена в установки.`);
      }
    } else {
      const target = instance();
      if (!target) { toast("Сначала создайте сборку", true); return editInstance(); }
      if (!(hit.versions || []).includes(target.version)) {
        return toast(`«${hit.title}» не поддерживает Minecraft ${target.version}. Выберите другую сборку.`, true);
      }
      if (hit.project_type === "mod" && !(hit.categories || []).includes(target.loader)) {
        return toast(target.loader === "vanilla"
          ? `В сборке «${target.name}» нет загрузчика модов. Выберите другую или измените эту.`
          : `«${hit.title}» не работает с ${LOADERS[target.loader]}.`, true);
      }
      if (tauri) {
        try {
          const res = await invoke("install_modrinth_project", {
            projectId: hit.project_id,
            instanceId: target.id,
            mcVersion: target.version,
            loader: target.loader
          });
          target.content = target.content || [];
          target.content.push({ projectId: hit.project_id, type: hit.project_type, title: hit.title });
          toast(res.message);
        } catch (e) {
          return toast(errorText(e), true);
        }
      } else {
        target.content = target.content || [];
        target.content.push({ projectId: hit.project_id, type: hit.project_type, title: hit.title });
        toast(`${TYPE_ONE[hit.project_type]} «${hit.title}» в списке сборки «${target.name}»`);
      }
      save(); renderDock(); refreshInstallButtons();
    }
  }

  const installButtons = new Map();
  function updateInstallButton(button, hit) {
    const added = isAdded(hit);
    button.disabled = added;
    button.classList.toggle("added", added);
    button.classList.toggle("primary", !added);
    button.replaceChildren(svg(added ? "check" : "download"), added ? "Добавлено" : "Установить");
  }
  function installButton(hit) {
    const button = h("button", { class: "btn primary", onclick: () => installProject(hit) });
    installButtons.set(button, hit);
    updateInstallButton(button, hit);
    return button;
  }
  function refreshInstallButtons() {
    for (const [button, hit] of installButtons) {
      if (button.isConnected) updateInstallButton(button, hit); else installButtons.delete(button);
    }
  }
  function downloads(hit) {
    return h("span", { class: "stat", title: `${hit.downloads.toLocaleString("ru-RU")} скачиваний` }, svg("download"), compact(hit.downloads));
  }

  function emptyBlock(title, text, action) {
    return h("div", { class: "empty" }, blockIcon("vanilla"), h("h2", {}, title), h("p", {}, text), action);
  }

  let stripType = "modpack";
  async function renderStrip() {
    const type = stripType, strip = $("strip");
    $("popular-title").textContent = type === "modpack" ? "Популярные сборки" : "Популярные моды";
    strip.replaceChildren(...Array.from({ length: 6 }, () => h("div", { class: "card skeleton" })));
    strip.scrollLeft = 0;
    try {
      const { hits } = await searchProjects({ type, limit: 15 });
      if (type !== stripType) return;
      strip.replaceChildren(...hits.map(hit => {
        const art = hit.featured_gallery || (hit.gallery || [])[0];
        const banner = h("div", { class: "card-banner" },
          art && h("img", { src: art, alt: "", loading: "lazy", onerror: e => e.target.remove() }),
          h("div", { class: "card-tags" }, tagsOf(hit).map(t => h("span", { class: "tag" }, t))),
          picture(hit.icon_url, loaderOf(hit) || "vanilla", "card-icon"));
        if (Number.isInteger(hit.color)) banner.style.backgroundColor = `#${hit.color.toString(16).padStart(6, "0")}`;
        return h("article", { class: "card" }, banner,
          h("div", { class: "card-body" }, h("h3", { title: hit.title }, hit.title), h("p", {}, hit.description)),
          h("div", { class: "card-foot" }, downloads(hit), h("span", { class: "grow" }), installButton(hit)));
      }));
    } catch {
      if (type !== stripType) return;
      strip.replaceChildren(emptyBlock("Каталог не отвечает", "Проверьте интернет и попробуйте ещё раз.",
        h("button", { class: "btn primary", onclick: renderStrip }, "Повторить")));
    }
  }

  /* ---------- Страницы ---------- */
  const other = $("page-other");
  const pageHead = (title, ...extra) => h("div", { class: "page-head" }, h("h1", {}, title), h("span", { class: "grow" }), ...extra);

  const playtimeUi = { total: 0, perInstance: {}, loaded: false };
  function formatPlaytime(secs) {
    const s = Math.max(0, Number(secs) || 0);
    const hrs = Math.floor(s / 3600);
    const mins = Math.floor((s % 3600) / 60);
    return `Наиграно: ${hrs} ч. ${mins} мин.`;
  }
  async function refreshPlaytimeUi() {
    if (!tauri) return;
    try {
      const st = await invoke("get_playtime_stats");
      playtimeUi.total = st.total_seconds || 0;
      playtimeUi.perInstance = st.per_instance || {};
      playtimeUi.loaded = true;
      if (route === "home" || route === "installs") renderPage();
    } catch {}
  }
  const metricsEl = document.createElement("div");
  metricsEl.className = "live-metrics";
  document.body.appendChild(metricsEl);
  if (tauri) {
    refreshPlaytimeUi();
    setInterval(async () => {
      try {
        const m = await invoke("get_game_process_metrics");
        metricsEl.classList.toggle("on", Boolean(m.running));
        if (m.running) {
          metricsEl.textContent = `javaw.exe · ОЗУ ${m.memory_mb} МБ · CPU ${m.cpu_percent}%`;
        }
      } catch {}
    }, 3000);
  }
  async function openModGraphModal(target) {
    if (!tauri) return toast("Доступно только в собранном приложении", true);
    try {
      const nodes = await invoke("get_mod_dependency_graph", { instanceId: target.id });
      if (!nodes.length) return toast("В папке mods/ пока нет модов");
      const rows = h("div", { class: "rows" }, nodes.map(n =>
        h("div", { class: "row" },
          h("div", { class: "row-main" },
            h("h3", {}, `${n.name} (${n.file_name})`),
            h("p", {}, `Требует: ${n.requires.length ? n.requires.join(", ") : "—"} · Нужен для: ${n.required_by.length ? n.required_by.join(", ") : "—"}`)),
          n.required_by.length > 0 && h("button", {
            type: "button", class: "btn danger",
            onclick: () => toast(`Внимание: этот мод требуется для ${n.required_by.join(", ")}`, true)
          }, "Зависимый"))));
      openModal(`Граф зависимостей: ${target.name}`, [rows], "Закрыть", () => {});
    } catch (e) {
      toast(errorText(e), true);
    }
  }
  function openUpgradeVersionModal(target) {
    const verInput = h("input", { class: "field", value: "1.21.1", placeholder: "Например, 1.21.1" });
    openModal(`Обновить «${target.name}» на другую версию MC`, [
      labeled("Целевая версия Minecraft", verInput),
      h("p", { class: "muted" }, "Проверит совместимые версии всех модов через Modrinth и скачает их в общий кэш.")
    ], "Обновить сборку", async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      const nextVer = verInput.value.trim();
      if (!nextVer) { toast("Укажите целевую версию", true); return false; }
      try {
        const rep = await invoke("upgrade_instance_version", {
          instanceId: target.id,
          targetVersion: nextVer,
          loader: target.loader
        });
        target.version = rep.target_version;
        save(); renderDock(); renderPage();
        toast(`Обновлено: ${rep.upgraded.length}, без пары: ${rep.skipped.length}`);
      } catch (e) {
        toast(errorText(e), true);
        return false;
      }
    });
  }
  async function openWorldInspectorModal(target, worldName) {
    if (!tauri) return toast("Доступно только в собранном приложении", true);
    try {
      const info = await invoke("inspect_world_nbt", { instanceId: target.id, worldName });
      const dpQuery = h("input", { class: "field coop-addr", placeholder: "Поиск датапака на Modrinth…" });
      const dpResults = h("div", { class: "rows" });
      const searchDp = async () => {
        try {
          const hits = await invoke("search_modrinth_datapacks", { query: dpQuery.value });
          dpResults.replaceChildren(...hits.map(hit =>
            h("div", { class: "row" },
              h("div", { class: "row-main" }, h("h3", {}, hit.title), h("p", {}, hit.description)),
              h("button", {
                type: "button", class: "btn primary",
                onclick: async () => {
                  try {
                    toast(await invoke("install_world_datapack", {
                      instanceId: target.id, worldName, projectId: hit.project_id
                    }));
                  } catch (e) { toast(errorText(e), true); }
                }
              }, "Установить"))));
        } catch (e) { toast(errorText(e), true); }
      };
      const installedBox = h("div", { class: "rows" },
        info.datapacks.length
          ? info.datapacks.map(dp => h("div", { class: "row" },
              h("div", { class: "row-main" }, h("h3", {}, dp)),
              h("button", {
                type: "button", class: "btn",
                onclick: async () => {
                  try {
                    await invoke("toggle_world_datapack", { instanceId: target.id, worldName, fileName: dp });
                    openWorldInspectorModal(target, worldName);
                  } catch (e) { toast(errorText(e), true); }
                }
              }, dp.endsWith(".disabled") ? "Включить" : "Отключить")))
          : h("p", { class: "muted" }, "Датапаков в этом мире пока нет."));
      openModal(`Мир: ${worldName}`, [
        h("div", { class: "coop-row" },
          h("strong", {}, `Сид: ${info.seed}`),
          h("button", {
            type: "button", class: "btn",
            onclick: () => navigator.clipboard?.writeText(info.seed).then(() => toast("Сид скопирован"))
          }, "Скопировать сид")),
        h("p", { class: "muted" },
          `Режим: ${info.game_mode} · Сложность: ${info.difficulty} · Размер: ${(info.size_bytes / 1048576).toFixed(1)} МБ`),
        h("strong", {}, "Установленные датапаки"),
        installedBox,
        h("div", { class: "coop-row" }, dpQuery,
          h("button", { type: "button", class: "btn", onclick: searchDp }, "Найти датапак")),
        dpResults
      ], "Готово", () => {});
    } catch (e) {
      toast(errorText(e), true);
    }
  }
  function openExternalLauncherImportModal() {
    const pathInput = h("input", {
      class: "field",
      placeholder: "Путь к папке инстанса Prism / MultiMC / XMCL или .minecraft"
    });
    openModal("Импортировать из другого лаунчера", [
      labeled("Папка сборки или .minecraft", pathInput),
      h("p", { class: "muted" }, "Перенесёт моды, ресурспаки, шейдеры, конфиги, миры и options.txt в новую сборку seuuxd launcher.")
    ], "Импортировать", async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      const src = pathInput.value.trim();
      if (!src) { toast("Укажите путь к папке", true); return false; }
      const created = { id: uid(), name: "Импорт…", icon: null, version: "1.21.4", loader: "fabric", content: [] };
      state.instances.push(created);
      state.instanceId = created.id;
      save(); renderDock();
      try {
        const res = await invoke("import_external_launcher_instance", {
          instanceId: created.id, sourcePath: src
        });
        created.name = res.name;
        created.version = res.mc_version;
        created.loader = res.loader;
        save(); renderDock(); renderPage();
        toast(`Импортирована «${res.name}» (${res.copied_files} файлов)`);
      } catch (e) {
        toast(errorText(e), true);
        return false;
      }
    });
  }

    const extraPrefs = {
    loaded: false,
    discord_rpc: true,
    download_mirror: "official",
    panorama_preset: "classic",
    custom_bg: "",
    accent: "emerald",
    proxy_enabled: false,
    proxy_url: "",
    auto_backup_worlds: true
  };
  function applyVisualPrefs() {
    document.documentElement.dataset.accent = extraPrefs.accent || "emerald";
    document.body.dataset.panorama = extraPrefs.panorama_preset || "classic";
    if (extraPrefs.custom_bg) {
      document.body.style.backgroundImage = `url(${extraPrefs.custom_bg})`;
      document.body.classList.add("has-custom-bg");
    } else {
      document.body.style.backgroundImage = "";
      document.body.classList.remove("has-custom-bg");
    }
  }
  async function loadExtraPrefsUi() {
    if (!tauri || extraPrefs.loaded) return;
    try {
      const data = await invoke("load_extra_prefs");
      Object.assign(extraPrefs, data);
      extraPrefs.loaded = true;
      applyVisualPrefs();
      if (route === "settings") renderPage();
    } catch {}
  }
  async function saveExtraPrefsUi() {
    applyVisualPrefs();
    if (!tauri) return toast("Настройки сохраняются в собранном приложении");
    try {
      const saved = await invoke("save_extra_prefs", { prefs: { ...extraPrefs } });
      Object.assign(extraPrefs, saved);
      applyVisualPrefs();
      toast("Дополнительные настройки сохранены");
    } catch (e) {
      toast(errorText(e), true);
    }
  }
  async function copyDiagnostics(instanceId = null, extraLog = "") {
    if (!tauri) return toast("Доступно только в собранном приложении", true);
    try {
      const report = await invoke("build_support_diagnostics", {
        instanceId: instanceId || instance()?.id || null,
        extraLog
      });
      await navigator.clipboard.writeText(report);
      toast("Диагностика скопирована в буфер обмена");
    } catch (e) {
      toast(errorText(e), true);
    }
  }
  async function checkAppUpdateOnBoot() {
    if (!tauri?.updater?.check) return;
    try {
      const update = await tauri.updater.check();
      if (!update) return;
      openModal(`Доступно обновление ${update.version}`, [
        h("p", {}, update.body || "Вышла новая версия seuuxd launcher.")
      ], "Обновить и перезапустить", async () => {
        try {
          await update.downloadAndInstall();
          if (tauri.process?.relaunch) await tauri.process.relaunch();
        } catch (e) {
          toast(errorText(e), true);
          return false;
        }
      });
    } catch {}
  }
  loadExtraPrefsUi();
  setTimeout(checkAppUpdateOnBoot, 2500);

  function openOptionsCopyModal(target) {
    const others = (state.instances || []).filter(x => x.id !== target.id);
    if (!others.length) return toast("Нет других сборок для переноса options.txt", true);
    const sel = h("select", { class: "field" }, others.map(o =>
      h("option", { value: o.id }, `${o.name} (${o.version})`)));
    openModal(`Импорт options.txt в «${target.name}»`, [
      labeled("Выберите исходную сборку", sel)
    ], "Перенести", async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      try {
        const msg = await invoke("copy_options_txt", {
          fromInstanceId: sel.value,
          toInstanceId: target.id
        });
        toast(msg);
      } catch (e) {
        toast(errorText(e), true);
        return false;
      }
    });
  }
  function releaseSettingsCard() {
    loadExtraPrefsUi();
    const rpcBtn = h("button", {
      type: "button", class: "switch", role: "switch",
      "aria-checked": String(extraPrefs.discord_rpc),
      onclick: () => {
        extraPrefs.discord_rpc = !extraPrefs.discord_rpc;
        rpcBtn.setAttribute("aria-checked", String(extraPrefs.discord_rpc));
      }
    });
    const backupBtn = h("button", {
      type: "button", class: "switch", role: "switch",
      "aria-checked": String(extraPrefs.auto_backup_worlds),
      onclick: () => {
        extraPrefs.auto_backup_worlds = !extraPrefs.auto_backup_worlds;
        backupBtn.setAttribute("aria-checked", String(extraPrefs.auto_backup_worlds));
      }
    });
    const mirrorSel = h("select", {
      class: "field", value: extraPrefs.download_mirror,
      onchange: e => { extraPrefs.download_mirror = e.target.value; }
    },
      h("option", { value: "official", selected: extraPrefs.download_mirror === "official" }, "Официальные серверы (Mojang / Modrinth)"),
      h("option", { value: "bmclapi", selected: extraPrefs.download_mirror === "bmclapi" }, "Зеркала (BMCLAPI / резервные CDN)"));
    const panoSel = h("select", {
      class: "field", value: extraPrefs.panorama_preset,
      onchange: e => { extraPrefs.panorama_preset = e.target.value; applyVisualPrefs(); }
    },
      h("option", { value: "classic", selected: extraPrefs.panorama_preset === "classic" }, "Панорама: Классика"),
      h("option", { value: "nether", selected: extraPrefs.panorama_preset === "nether" }, "Панорама: Незер"),
      h("option", { value: "end", selected: extraPrefs.panorama_preset === "end" }, "Панорама: Энд"));
    const accentSel = h("select", {
      class: "field", value: extraPrefs.accent,
      onchange: e => { extraPrefs.accent = e.target.value; applyVisualPrefs(); }
    },
      h("option", { value: "emerald", selected: extraPrefs.accent === "emerald" }, "Изумрудный"),
      h("option", { value: "blue", selected: extraPrefs.accent === "blue" }, "Неоновый синий"),
      h("option", { value: "purple", selected: extraPrefs.accent === "purple" }, "Фиолетовый эндер"),
      h("option", { value: "orange", selected: extraPrefs.accent === "orange" }, "Оранжевый"));
    const pickBg = () => {
      const inp = document.createElement("input");
      inp.type = "file";
      inp.accept = "image/*,.gif";
      inp.onchange = () => {
        const f = inp.files?.[0];
        if (!f) return;
        const r = new FileReader();
        r.onload = () => {
          extraPrefs.custom_bg = String(r.result || "");
          applyVisualPrefs();
          toast("Фон выбран — нажмите «Сохранить параметры»");
        };
        r.readAsDataURL(f);
      };
      inp.click();
    };
    const proxyToggle = h("button", {
      type: "button", class: "switch", role: "switch",
      "aria-checked": String(extraPrefs.proxy_enabled),
      onclick: () => {
        extraPrefs.proxy_enabled = !extraPrefs.proxy_enabled;
        proxyToggle.setAttribute("aria-checked", String(extraPrefs.proxy_enabled));
      }
    });
    const proxyInput = h("input", {
      class: "field coop-addr",
      placeholder: "socks5://127.0.0.1:1080 или http://127.0.0.1:8080",
      value: extraPrefs.proxy_url,
      oninput: e => { extraPrefs.proxy_url = e.target.value; }
    });
    return h("div", { class: "coop-card" },
      h("strong", {}, "Интеграции, зеркала, оформление и прокси"),
      h("div", { class: "coop-row" }, rpcBtn, h("span", {}, "Discord Rich Presence"),
        backupBtn, h("span", {}, "Авто-бэкап миров перед запуском игры")),
      h("div", { class: "coop-row" }, mirrorSel, panoSel, accentSel),
      h("div", { class: "coop-row" },
        h("button", { type: "button", class: "btn", onclick: pickBg }, "Свой фон / GIF"),
        h("button", { type: "button", class: "btn", onclick: () => { extraPrefs.custom_bg = ""; applyVisualPrefs(); } }, "Сбросить фон")),
      h("div", { class: "coop-row" }, proxyToggle, h("span", {}, "Прокси:"), proxyInput,
        h("button", {
          type: "button", class: "btn",
          onclick: async () => {
            if (!tauri) return;
            try {
              const res = await invoke("test_proxy_connection", { proxyUrl: extraPrefs.proxy_url });
              toast(res);
            } catch (e) { toast(errorText(e), true); }
          }
        }, "Проверить соединение")),
      h("div", { class: "coop-row" },
        h("button", { type: "button", class: "btn primary", onclick: saveExtraPrefsUi }, "Сохранить параметры"),
        h("button", { type: "button", class: "btn", onclick: () => copyDiagnostics() }, "Скопировать диагностику для техподдержки")));
  }

  const proCfg = {
    loaded: false,
    width: 1280,
    height: 720,
    fullscreen: false,
    jvm_preset: "g1gc",
    custom_jvm_args: "",
    on_launch: "keep",
    cacheBytes: 0,
    cacheFiles: 0
  };
  async function refreshProConfig() {
    if (!tauri) return;
    try {
      const cfg = await invoke("load_launcher_config");
      Object.assign(proCfg, cfg);
      const stats = await invoke("get_cache_stats");
      proCfg.cacheBytes = stats.bytes || 0;
      proCfg.cacheFiles = stats.files || 0;
      proCfg.loaded = true;
      if (route === "settings") renderPage();
    } catch {}
  }
  async function persistProConfig() {
    if (!tauri) return toast("Настройки сохраняются в собранном приложении");
    try {
      const saved = await invoke("save_launcher_config", {
        config: {
          width: Number(proCfg.width) || 1280,
          height: Number(proCfg.height) || 720,
          fullscreen: Boolean(proCfg.fullscreen),
          jvm_preset: proCfg.jvm_preset,
          custom_jvm_args: proCfg.custom_jvm_args,
          on_launch: proCfg.on_launch
        }
      });
      Object.assign(proCfg, saved);
      toast("Настройки сохранены в config.json");
    } catch (e) {
      toast(errorText(e), true);
    }
  }
  function openSmartPresetsModal(targetItem) {
    const target = targetItem || instance();
    if (!target) return toast("Сначала создайте сборку", true);
    const options = [
      ["fps", "Оптимизация FPS (Sodium + Lithium / Embeddium)"],
      ["shaders", "Поддержка шейдеров (Iris / Oculus)"],
      ["voice", "Голосовой чат (Simple Voice Chat)"],
      ["minimap", "Миникарта (Xaero's Minimap)"]
    ];
    const picked = new Set(["fps"]);
    const box = h("div", { class: "preset-list" }, options.map(([key, title]) => {
      const cb = h("input", {
        type: "checkbox",
        checked: picked.has(key),
        onchange: e => { if (e.target.checked) picked.add(key); else picked.delete(key); }
      });
      return h("label", { class: "preset-item" }, cb, h("span", {}, title));
    }));
    openModal(`Умные пресеты: ${target.name}`, [
      box,
      h("p", { class: "muted" }, `Совместимые версии под ${target.version} (${target.loader}) скачаются с Modrinth в общий кэш.`)
    ], "Установить выбранные", async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      if (!picked.size) { toast("Выберите хотя бы один пресет", true); return false; }
      try {
        const list = await invoke("install_smart_presets", {
          instanceId: target.id,
          mcVersion: target.version,
          loader: target.loader,
          presets: Array.from(picked)
        });
        toast(list.length ? `Установлено модов: ${list.length}` : "Подходящие файлы не найдены");
      } catch (e) {
        toast(errorText(e), true);
        return false;
      }
    });
  }
  async function checkModUpdatesModal(target) {
    if (!tauri) return toast("Доступно только в собранном приложении", true);
    toast("Проверка хэшей модов через Modrinth…");
    try {
      const updates = await invoke("check_mod_updates", {
        instanceId: target.id,
        mcVersion: target.version,
        loader: target.loader
      });
      if (!updates.length) return toast("Все моды уже обновлены до последних версий");
      const list = h("div", { class: "rows" }, updates.map(u =>
        h("div", { class: "row" },
          h("div", { class: "row-main" },
            h("h3", {}, u.old_file),
            h("p", {}, `-> ${u.new_file} (${u.new_version})`)))));
      openModal(`Доступно обновлений: ${updates.length}`, [list], "Обновить все в 1 клик", async () => {
        try {
          const count = await invoke("apply_mod_updates", { instanceId: target.id, updates });
          toast(`Обновлено модов: ${count}`);
        } catch (e) {
          toast(errorText(e), true);
          return false;
        }
      });
    } catch (e) {
      toast(errorText(e), true);
    }
  }
  function openCoopPackSyncModal() {
    const codeBox = h("textarea", {
      class: "field",
      rows: "4",
      placeholder: "Вставьте код SEUUXD1:... от друга или нажмите «Экспортировать код сборки для друга»"
    });
    const exportCode = async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      const active = instance();
      if (!active) return toast("Сначала выберите сборку", true);
      try {
        const code = await invoke("export_coop_pack_code", {
          instanceId: active.id,
          name: active.name,
          mcVersion: active.version,
          loader: active.loader
        });
        codeBox.value = code;
        navigator.clipboard?.writeText(code).catch(() => {});
        toast("Код сборки создан и скопирован в буфер");
      } catch (e) {
        toast(errorText(e), true);
      }
    };
    openModal("Синхронизация сборки для друга", [
      h("div", { class: "coop-row" },
        h("button", { type: "button", class: "btn", onclick: exportCode }, "Экспортировать код сборки для друга")),
      codeBox
    ], "Импортировать сборку по коду/файлу", async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      const raw = codeBox.value.trim();
      if (!raw) { toast("Вставьте код сборки", true); return false; }
      const created = {
        id: uid(),
        name: "Сборка друга",
        icon: null,
        version: "1.21.4",
        loader: "fabric",
        content: []
      };
      state.instances.push(created);
      state.instanceId = created.id;
      save(); renderDock();
      try {
        const res = await invoke("import_coop_pack_code", { instanceId: created.id, code: raw });
        created.name = res.name;
        created.version = res.mc_version;
        created.loader = res.loader;
        save(); renderDock(); renderPage();
        toast(`Развёрнута «${res.name}» (${res.restored}/${res.total} модов)`);
      } catch (e) {
        toast(errorText(e), true);
        return false;
      }
    });
  }
  function extraSettingsCards() {
    if (!proCfg.loaded) refreshProConfig();
    const wInput = h("input", {
      class: "field", type: "number", value: String(proCfg.width), style: "width: 96px",
      oninput: e => { proCfg.width = Number(e.target.value) || 1280; }
    });
    const hInput = h("input", {
      class: "field", type: "number", value: String(proCfg.height), style: "width: 96px",
      oninput: e => { proCfg.height = Number(e.target.value) || 720; }
    });
    const fullSwitch = h("button", {
      type: "button", class: "switch", role: "switch",
      "aria-checked": String(proCfg.fullscreen),
      onclick: () => {
        proCfg.fullscreen = !proCfg.fullscreen;
        fullSwitch.setAttribute("aria-checked", String(proCfg.fullscreen));
      }
    });
    const jvmSelect = h("select", {
      class: "field", value: proCfg.jvm_preset,
      onchange: e => { proCfg.jvm_preset = e.target.value; }
    },
      h("option", { value: "standard", selected: proCfg.jvm_preset === "standard" }, "Стандартный"),
      h("option", { value: "g1gc", selected: proCfg.jvm_preset === "g1gc" }, "G1GC (для средних ПК)"),
      h("option", { value: "zgc", selected: proCfg.jvm_preset === "zgc" }, "ZGC / Shenandoah (для мощных ПК)"));
    const customArgs = h("input", {
      class: "field coop-addr",
      placeholder: "Дополнительные аргументы JVM (необязательно)",
      value: proCfg.custom_jvm_args,
      oninput: e => { proCfg.custom_jvm_args = e.target.value; }
    });
    const launchMode = h("select", {
      class: "field", value: proCfg.on_launch,
      onchange: e => { proCfg.on_launch = e.target.value; }
    },
      h("option", { value: "minimize", selected: proCfg.on_launch === "minimize" }, "Свернуть в трей"),
      h("option", { value: "keep", selected: proCfg.on_launch === "keep" }, "Оставить открытым"),
      h("option", { value: "close", selected: proCfg.on_launch === "close" }, "Закрыть лаунчер"));
    const cacheMb = (proCfg.cacheBytes / 1048576).toFixed(1);
    return h("div", { class: "coop-grid" },
      h("div", { class: "coop-card" },
        h("strong", {}, "Окно игры"),
        h("div", { class: "coop-row" }, wInput, h("span", {}, "×"), hInput,
          ...[[854, 480], [1280, 720], [1920, 1080]].map(([pw, ph]) =>
            h("button", {
              type: "button", class: "btn",
              onclick: () => { proCfg.width = pw; proCfg.height = ph; wInput.value = String(pw); hInput.value = String(ph); }
            }, `${pw}×${ph}`))),
        h("div", { class: "coop-row" }, fullSwitch, h("span", {}, "Полноэкранный режим"))),
      h("div", { class: "coop-card" },
        h("strong", {}, "Оптимизация JVM и поведение при запуске"),
        h("div", { class: "coop-row" }, jvmSelect, customArgs),
        h("div", { class: "coop-row" }, h("span", {}, "При запуске игры:"), launchMode,
          h("button", { type: "button", class: "btn primary", onclick: persistProConfig }, "Сохранить настройки"))),
      h("div", { class: "coop-card" },
        h("strong", {}, `Общий кэш (cache/): ${cacheMb} МБ (${proCfg.cacheFiles} файлов)`),
        h("div", { class: "coop-row" },
          h("button", {
            type: "button", class: "btn",
            onclick: async () => {
              if (!tauri) return;
              try {
                const cleared = await invoke("cleanup_unused_cache");
                toast(`Удалено файлов: ${cleared.files} (${(cleared.bytes / 1048576).toFixed(1)} МБ)`);
                refreshProConfig();
              } catch (e) { toast(errorText(e), true); }
            }
          }, "Очистить неиспользуемый кэш"),
                    h("button", {
            type: "button", class: "btn",
            onclick: async () => {
              if (!tauri) return;
              try {
                const picked = await invoke("pick_data_dir_dialog");
                if (!picked) return;
                const saved = await invoke("set_data_dir", { path: picked });
                toast(`Папка данных: ${saved}`);
                refreshProConfig();
              } catch (e) { toast(errorText(e), true); }
            }
          }, "Выбрать папку данных (по умолчанию D:\\)"),

          h("button", {
            type: "button", class: "btn",
            onclick: () => tauri && invoke("open_launcher_root").catch(e => toast(errorText(e), true))
          }, "Открыть корневую папку лаунчера"))), releaseSettingsCard());
  }

  function manageInstanceFiles(item, activeKind = "mods") {
    const labels = { mods: "Моды", resourcepacks: "Ресурспаки", shaderpacks: "Шейдеры", saves: "Миры", screenshots: "Скриншоты", configs: "Конфиги" };
    const listBox = h("div", { class: "rows" }, h("p", { class: "muted" }, "Загрузка…"));
    const loadList = async kind => {
      if (!tauri) {
        listBox.replaceChildren(h("p", { class: "muted" }, "Просмотр папок доступен в собранном приложении."));
        return;
      }
      try {
        if (kind === "configs") {
          const files = await invoke("list_instance_configs", { instanceId: item.id });
          if (!files.length) {
            listBox.replaceChildren(h("p", { class: "muted" }, "В папке config/ пока нет файлов (.toml, .json, .properties, .cfg)."));
            return;
          }
          const editor = h("textarea", { class: "cfg-editor", placeholder: "Выберите файл конфига выше" });
          let currentRel = files[0];
          const openCfg = async rel => {
            currentRel = rel;
            try { editor.value = await invoke("read_instance_config", { instanceId: item.id, relPath: rel }); }
            catch (e) { toast(errorText(e), true); }
          };
          const sel = h("select", { class: "field coop-addr", onchange: e => openCfg(e.target.value) },
            files.map(f => h("option", { value: f }, f)));
          listBox.replaceChildren(
            h("div", { class: "coop-row" }, sel,
              h("button", {
                type: "button", class: "btn primary",
                onclick: async () => {
                  try {
                    await invoke("write_instance_config", { instanceId: item.id, relPath: currentRel, content: editor.value });
                    toast(`Сохранено: config/${currentRel}`);
                  } catch (e) { toast(errorText(e), true); }
                }
              }, "Сохранить конфиг")),
            editor);
          openCfg(currentRel);
          return;
        }
        if (kind === "screenshots") {
          const shots = await invoke("list_instance_screenshots", { instanceId: item.id });
          if (!shots.length) {
            listBox.replaceChildren(h("p", { class: "muted" }, "Скриншотов пока нет (нажмите F2 в игре)."));
            return;
          }
          listBox.replaceChildren(h("div", { class: "shot-grid" }, shots.map(s =>
            h("div", { class: "shot-card" },
              h("img", { src: s.data_url, alt: s.name }),
              h("span", {}, s.name)))));
          return;
        }
        const items = await invoke("list_instance_files", { instanceId: item.id, kind });
        if (!items.length) {
          listBox.replaceChildren(h("p", { class: "muted" }, "В этой папке пока пусто."));
          return;
        }
        listBox.replaceChildren(...items.map(entry => h("div", { class: "row" },
          h("div", { class: "row-main" },
            h("h3", {}, entry.name),
            h("p", {}, entry.is_dir ? "Папка мира" : entry.enabled ? "Включён" : "Отключён (.disabled)")),
          kind === "mods" && h("button", {
            class: entry.enabled ? "btn" : "btn primary",
            onclick: async () => {
              try {
                await invoke("toggle_instance_mod", { instanceId: item.id, fileName: entry.name });
                loadList(kind);
              } catch (e) { toast(errorText(e), true); }
            }
          }, entry.enabled ? "Отключить" : "Включить"),
          h("button", {
            class: "btn icon",
            title: "Удалить",
            onclick: async () => {
              try {
                await invoke("delete_instance_file", { instanceId: item.id, kind, fileName: entry.name });
                loadList(kind);
              } catch (e) { toast(errorText(e), true); }
            }
          }, svg("trash")))));
      } catch (e) {
        listBox.replaceChildren(h("p", { class: "error" }, errorText(e)));
      }
    };
    const tabs = h("div", { class: "seg" }, Object.entries(labels).map(([k, title]) => h("button", {
      type: "button",
      class: k === activeKind ? "on" : "",
      onclick: e => {
        for (const b of tabs.children) b.classList.toggle("on", b === e.currentTarget);
        loadList(k);
      }
    }, title)));
    const toolsBar = h("div", { class: "coop-row" },
      h("button", { type: "button", class: "btn", onclick: () => openSmartPresetsModal(item) }, "Умные пресеты"),
      h("button", { type: "button", class: "btn", onclick: () => checkModUpdatesModal(item) }, "Проверить обновления модов"),
      h("button", { type: "button", class: "btn", onclick: () => openOptionsCopyModal(item) }, "Импорт options.txt"),
      h("button", {
        type: "button", class: "btn",
        onclick: async () => {
          if (!tauri) return;
          try { toast(await invoke("backup_instance_worlds", { instanceId: item.id })); }
          catch (e) { toast(errorText(e), true); }
        }
      }, "Создать бэкап (.zip)"));
    openModal(`Файлы: ${item.name}`, [toolsBar, tabs, listBox], "Готово", () => {});
    loadList(activeKind);
  }

  function importMrpackModal() {
    const pathInput = h("input", {
      class: "field",
      placeholder: "C:\\Users\\...\\modpack.mrpack"
    });
    openModal("Импортировать .mrpack", [
      labeled("Путь к локальному файлу .mrpack", pathInput),
      h("p", { class: "muted" }, "Распакует modrinth.index.json, перенесёт overrides и скачает файлы через общий SHA-1 кэш.")
    ], "Импортировать", async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      const filePath = pathInput.value.trim();
      if (!filePath) { toast("Укажите путь к файлу .mrpack", true); return false; }
      const created = {
        id: uid(),
        name: "Импорт .mrpack…",
        icon: null,
        version: "1.21.4",
        loader: "fabric",
        content: []
      };
      state.instances.push(created);
      state.instanceId = created.id;
      save(); renderDock(); renderPage();
      try {
        const res = await invoke("import_local_mrpack", {
          instanceId: created.id,
          mrpackPath: filePath
        });
        created.name = res.title;
        created.version = res.mc_version;
        created.loader = res.loader;
        save(); renderDock(); renderPage();
        toast(`Сборка «${res.title}» импортирована (${res.files_downloaded} файлов)`);
      } catch (e) {
        toast(errorText(e), true);
        return false;
      }
    });
  }

  function installsPage() {
    const create = () => h("button", { class: "btn primary", onclick: () => editInstance() }, "Новая сборка");
    return [pageHead("Установки", h("button", { class: "btn", onclick: importMrpackModal }, "Импортировать .mrpack"), create()),
      state.instances.length ? h("div", { class: "rows" }, state.instances.map(i => {
        const active = i === instance(), count = (i.content || []).length;
        return h("div", { class: active ? "row on" : "row" }, picture(i.icon, i.loader),
          h("div", { class: "row-main" }, h("h3", {}, i.name), h("p", {}, describe(i)),
            count > 0 && h("div", { class: "row-tags" }, i.content.slice(0, 6).map(c => h("span", { class: "tag" }, c.title)), count > 6 && h("span", { class: "tag" }, `ещё ${count - 6}`))),
          h("button", { class: active ? "btn" : "btn primary", disabled: active, onclick: () => selectInstance(i.id) }, active ? "Выбрана" : "Выбрать"),
          h("button", { class: "btn", onclick: () => editInstance(i) }, "Изменить"),
          h("button", { class: "btn", onclick: () => manageInstanceFiles(i) }, "Файлы"),
          h("button", { class: "btn", onclick: () => openFolder(i.id) }, "Папка"),
          h("button", { class: "btn icon", title: "Убрать из списка", "aria-label": `Убрать ${i.name}`, onclick: () => removeInstance(i) }, svg("trash")));
      })) : emptyBlock("Сборок пока нет", "Создайте сборку с нужной версией или возьмите готовую в каталоге.", h("div", { class: "line" }, create(), h("button", { class: "btn", onclick: () => go("catalog") }, "Открыть каталог")))];
  }

  function serversPage() {
    const add = () => {
      const name = h("input", { class: "field", maxlength: "48", placeholder: "Мой сервер" });
      const address = h("input", { class: "field", maxlength: "120", placeholder: "play.example.com", spellcheck: "false" });
      openModal("Добавить сервер", [h("label", {}, "Адрес", address), h("label", {}, "Название", name)], "Добавить", () => {
        const value = address.value.trim();
        if (!/^[\p{L}\p{N}]([\p{L}\p{N}.-]*[\p{L}\p{N}])?(:\d{1,5})?$/u.test(value)) return "Введите адрес вида play.example.com или 1.2.3.4:25565";
        if (state.servers.some(s => s.address.toLowerCase() === value.toLowerCase())) return "Этот сервер уже в списке";
        state.servers.push({ id: uid(), name: name.value.trim() || value, address: value });
        save(); renderPage();
      });
    };
    const button = () => h("button", { class: "btn primary", onclick: add }, "Добавить сервер");
    const row = server => {
      const icon = h("div", { class: "ico cube" }, blockIcon("vanilla"));
      const motd = h("p", {}, "Проверяем…"), online = h("span", { class: "stat" });
      getJson(SERVER_STATUS + encodeURIComponent(server.address)).then(data => {
        if (!data.online) { motd.textContent = "Сервер не отвечает"; return; }
        motd.textContent = (data.motd?.clean || "").replace(/\s+/g, " ").trim() || "Сервер в сети";
        online.textContent = `${(data.players?.online ?? 0).toLocaleString("ru-RU")} из ${(data.players?.max ?? 0).toLocaleString("ru-RU")}`;
        if (/^data:image\/png;base64,/.test(data.icon || "")) icon.replaceChildren(h("img", { class: "ico", src: data.icon, alt: "" }));
      }).catch(() => { motd.textContent = "Не удалось проверить статус"; });
      return h("div", { class: "row" }, icon,
        h("div", { class: "row-main" }, h("h3", {}, server.name, server.name !== server.address && h("small", {}, server.address)), motd),
        online,
        h("button", { class: "btn", onclick: () => navigator.clipboard.writeText(server.address).then(() => toast("Адрес скопирован"), () => toast("Не удалось скопировать адрес", true)) }, "Копировать адрес"),
        h("button", { class: "btn icon", title: "Удалить", "aria-label": `Удалить ${server.name}`, onclick: () => {
          state.servers = state.servers.filter(s => s !== server); save(); renderPage();
        } }, svg("trash")));
    };
    return [pageHead("Сервера", button()),
      state.servers.length ? h("div", { class: "rows" }, state.servers.map(row))
        : emptyBlock("Список серверов пуст", "Добавьте адрес, и лаунчер покажет, сколько игроков сейчас в сети.", button())];
  }

  const filter = { type: "modpack", query: "", sort: "downloads", version: "", loader: "", offset: 0 };
  function catalogPage() {
    const results = h("div", { class: "rows" }), pager = h("div", { class: "pager" });
    let request = 0, timer = 0;
    const draw = async () => {
      const mine = ++request;
      results.replaceChildren(...Array.from({ length: 6 }, () => h("div", { class: "row skeleton" }, h("div", { class: "ico" }))));
      pager.replaceChildren();
      try {
        const data = await searchProjects(filter);
        if (mine !== request) return;
        if (!data.hits.length) {
          results.replaceChildren(emptyBlock("Ничего не нашлось", "Измените запрос или сбросьте фильтры."));
          return;
        }
        results.replaceChildren(...data.hits.map(hit => h("article", { class: "row" },
          picture(hit.icon_url, loaderOf(hit) || "vanilla"),
          h("div", { class: "row-main" }, h("h3", {}, hit.title, h("small", {}, hit.author)), h("p", {}, hit.description),
            h("div", { class: "row-tags" }, tagsOf(hit, 4).map(t => h("span", { class: "tag" }, t)))),
          downloads(hit),
          h("button", { class: "btn icon", title: "Открыть на Modrinth", "aria-label": `Открыть ${hit.title} на Modrinth`, onclick: () => {
            const url = `https://modrinth.com/${hit.project_type}/${encodeURIComponent(hit.slug)}`;
            if (tauri) invoke("open_project_page", { url }).catch(e => toast(errorText(e), true)); else open(url, "_blank", "noopener");
          } }, svg("link")),
          installButton(hit))));
        const page = filter.offset / 20 + 1, pages = Math.max(1, Math.ceil(data.total_hits / 20));
        const turn = step => { filter.offset += step * 20; other.scrollTop = 0; draw(); };
        pager.replaceChildren(
          h("button", { class: "btn icon", disabled: page <= 1, "aria-label": "Предыдущая страница", onclick: () => turn(-1) }, svg("left")),
          h("span", {}, `${page} из ${pages.toLocaleString("ru-RU")}`),
          h("button", { class: "btn icon", disabled: page >= pages, "aria-label": "Следующая страница", onclick: () => turn(1) }, svg("right")));
      } catch {
        if (mine === request) results.replaceChildren(emptyBlock("Каталог не отвечает", "Проверьте интернет и попробуйте ещё раз.", h("button", { class: "btn primary", onclick: draw }, "Повторить")));
      }
    };
    const change = (key, value) => { filter[key] = value; filter.offset = 0; draw(); };
    const select = (key, label, options) => {
      const el = h("select", { class: "field", "aria-label": label, onchange: e => change(key, e.target.value) }, options.map(([v, text]) => h("option", { value: v }, text)));
      el.value = filter[key];
      return el;
    };
    const version = select("version", "Версия игры", [["", "Все версии"]]);
    getVersions().then(m => {
      version.append(...m.versions.filter(v => v.type === "release").map(v => h("option", { value: v.id }, v.id)));
      version.value = filter.version;
    }).catch(() => {});
    const loader = select("loader", "Загрузчик", [["", "Любой загрузчик"], ...Object.entries(LOADERS).filter(([id]) => id !== "vanilla")]);
    const showLoader = () => { loader.hidden = !["mod", "modpack"].includes(filter.type); };
    const tabs = h("div", { class: "seg" }, Object.entries(TYPES).map(([id, label]) => h("button", {
      class: id === filter.type ? "on" : "",
      onclick: e => {
        for (const b of tabs.children) b.classList.toggle("on", b === e.currentTarget);
        if (!["mod", "modpack"].includes(id)) { filter.loader = ""; loader.value = ""; }
        filter.type = id; showLoader(); change("offset", 0);
      }
    }, label)));
    showLoader();
    draw();
    return [pageHead("Каталог модов"),
      h("div", { class: "filters" }, tabs,
        h("input", { class: "field search", type: "search", placeholder: "Поиск по Modrinth", "aria-label": "Поиск", value: filter.query, oninput: e => {
          clearTimeout(timer);
          const value = e.target.value.trim();
          timer = setTimeout(() => change("query", value), 300);
        } }),
        select("sort", "Сортировка", [["downloads", "По скачиваниям"], ["relevance", "По релевантности"], ["follows", "По подпискам"], ["newest", "Новые"], ["updated", "Недавно обновлённые"]]),
        version, loader),
      results, pager];
  }

  const coopUi = {
    port: "25565",
    tunnel: false,
    active: false,
    busy: false,
    address: "",
    status: "Комната не запущена",
    logs: []
  };
  let coopEventsReady = false;
  function ensureCoopEvents() {
    if (coopEventsReady || !tauri?.event) return;
    coopEventsReady = true;
    tauri.event.listen("coop-log", ev => {
      if (!ev?.payload) return;
      coopUi.logs.push(ev.payload);
      if (coopUi.logs.length > 80) coopUi.logs.shift();
      if (route === "coop") renderPage();
    });
    tauri.event.listen("coop-status", ev => {
      if (!ev?.payload) return;
      coopUi.active = Boolean(ev.payload.active);
      coopUi.address = ev.payload.address || "";
      coopUi.status = ev.payload.status || coopUi.status;
      if (route === "coop") renderPage();
    });
  }
  const cloudUi = {
    tab: "local",
    token: localStorage.getItem("seuuxd_gh_token") || "",
    repo: localStorage.getItem("seuuxd_gh_repo") || "mc-cloud-server",
    version: "1.21.4",
    core: "paper",
    state: "stopped",
    address: "",
    console: "",
    updatedAt: "",
    busy: false,
    timer: null
  };
  function saveCloudPrefs() {
    try {
      localStorage.setItem("seuuxd_gh_token", cloudUi.token);
      localStorage.setItem("seuuxd_gh_repo", cloudUi.repo);
    } catch {}
  }
  function stopCloudPolling() {
    if (cloudUi.timer) {
      clearInterval(cloudUi.timer);
      cloudUi.timer = null;
    }
  }
  function startCloudPolling() {
    stopCloudPolling();
    if (!tauri) return;
    const tick = async () => {
      if (!cloudUi.token.trim()) return;
      try {
        const st = await invoke("cloud_poll_status", {
          token: cloudUi.token.trim(),
          repo: cloudUi.repo.trim() || "mc-cloud-server"
        });
        cloudUi.state = st.state || cloudUi.state;
        cloudUi.address = st.address || "";
        cloudUi.console = st.console || "";
        cloudUi.updatedAt = st.updated_at || "";
        if (st.state === "stopped") stopCloudPolling();
        if (route === "coop" && cloudUi.tab === "cloud") renderPage();
      } catch (e) {
        cloudUi.console = errorText(e);
      }
    };
    tick();
    cloudUi.timer = setInterval(tick, 5000);
  }
  function cloudCoopCard() {
    const tokenInput = h("input", {
      class: "field coop-addr",
      type: "password",
      placeholder: "GitHub Personal Access Token (repo + workflow)",
      value: cloudUi.token,
      oninput: e => { cloudUi.token = e.target.value; saveCloudPrefs(); }
    });
    const repoInput = h("input", {
      class: "field",
      placeholder: "mc-cloud-server или user/repo",
      value: cloudUi.repo,
      style: "width: 220px",
      oninput: e => { cloudUi.repo = e.target.value; saveCloudPrefs(); }
    });
    const verInput = h("input", {
      class: "field",
      placeholder: "1.21.4",
      value: cloudUi.version,
      style: "width: 110px",
      oninput: e => { cloudUi.version = e.target.value; }
    });
    const coreSelect = h("select", {
      class: "field",
      value: cloudUi.core,
      onchange: e => { cloudUi.core = e.target.value; }
    },
      h("option", { value: "paper", selected: cloudUi.core === "paper" }, "Paper"),
      h("option", { value: "fabric", selected: cloudUi.core === "fabric" }, "Fabric"));
    const addrInput = h("input", {
      class: "field coop-addr",
      readonly: true,
      placeholder: "Адрес bore.pub:XXXXX появится после запуска",
      value: cloudUi.address
    });
    const stateLabels = {
      stopped: "Остановлен",
      starting: "Запуск раннера GitHub Actions…",
      online: "Онлайн (16 ГБ ОЗУ)",
      stopping: "Остановка и сохранение мира…"
    };
    const setupRepo = async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      cloudUi.busy = true;
      renderPage();
      try {
        const res = await invoke("cloud_setup_repo", {
          token: cloudUi.token.trim(),
          repo: cloudUi.repo.trim() || "mc-cloud-server"
        });
        cloudUi.repo = res.repo_full;
        saveCloudPrefs();
        toast(res.message);
      } catch (e) {
        toast(errorText(e), true);
      } finally {
        cloudUi.busy = false;
        if (route === "coop") renderPage();
      }
    };
    const startCloud = async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      cloudUi.busy = true;
      cloudUi.state = "starting";
      renderPage();
      try {
        const active = instance();
        const res = await invoke("cloud_start_server", {
          token: cloudUi.token.trim(),
          repo: cloudUi.repo.trim() || "mc-cloud-server",
          mcVersion: cloudUi.version.trim() || (active?.version || "1.21.4"),
          serverCore: cloudUi.core,
          instanceId: active?.id || null
        });
        cloudUi.repo = res.repo_full;
        saveCloudPrefs();
        toast(res.message);
        startCloudPolling();
      } catch (e) {
        cloudUi.state = "stopped";
        toast(errorText(e), true);
      } finally {
        cloudUi.busy = false;
        if (route === "coop") renderPage();
      }
    };
    const stopCloud = async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      cloudUi.busy = true;
      cloudUi.state = "stopping";
      renderPage();
      try {
        const msg = await invoke("cloud_stop_server", {
          token: cloudUi.token.trim(),
          repo: cloudUi.repo.trim() || "mc-cloud-server"
        });
        toast(msg);
        startCloudPolling();
      } catch (e) {
        toast(errorText(e), true);
      } finally {
        cloudUi.busy = false;
        if (route === "coop") renderPage();
      }
    };
    return h("div", { class: "coop-grid" },
      h("div", { class: "coop-card" },
        h("div", { class: "coop-row" }, tokenInput, repoInput,
          h("button", { class: "btn", disabled: cloudUi.busy, onclick: setupRepo }, "Подготовить репозиторий")),
        h("div", { class: "coop-row" },
          h("strong", {}, "Версия:"), verInput,
          h("strong", {}, "Ядро:"), coreSelect,
          h("button", {
            class: "btn primary",
            disabled: cloudUi.busy || cloudUi.state === "online" || cloudUi.state === "starting",
            onclick: startCloud
          }, "Запустить облачный сервер"),
          h("button", {
            class: "btn danger",
            disabled: cloudUi.busy,
            onclick: stopCloud
          }, "Остановить и сохранить мир")),
        h("p", { class: "muted" },
          `Статус: ${stateLabels[cloudUi.state] || cloudUi.state}${cloudUi.updatedAt ? ` · обновлено ${cloudUi.updatedAt} UTC` : ""}`),
        h("div", { class: "coop-row" },
          addrInput,
          h("button", {
            class: "btn primary",
            disabled: !cloudUi.address,
            onclick: () => {
              const parsed = parseServerAddress(cloudUi.address);
              if (parsed) launch(parsed);
            }
          }, "Подключиться"),
          h("button", {
            class: "btn",
            disabled: !cloudUi.address,
            onclick: () => navigator.clipboard.writeText(cloudUi.address)
              .then(() => toast("Адрес облачного сервера скопирован"), () => toast("Не удалось скопировать", true))
          }, "Копировать IP"))),
      h("div", { class: "coop-card" },
        h("strong", {}, "Консоль облачного сервера"),
        h("pre", { class: "cloud-console" }, cloudUi.console || "Нажмите «Запустить облачный сервер», чтобы поднять мир на GitHub Actions.")));
  }

  function coopPage() {
    ensureCoopEvents();
    const portInput = h("input", {
      class: "field",
      type: "number",
      min: "1",
      max: "65535",
      value: coopUi.port,
      style: "width: 140px",
      oninput: e => { coopUi.port = e.target.value; }
    });
    const tunnelBtn = h("button", {
      type: "button",
      class: "switch",
      role: "switch",
      "aria-label": "Режим туннеля (для серого IP)",
      "aria-checked": String(coopUi.tunnel),
      onclick: () => {
        coopUi.tunnel = !coopUi.tunnel;
        tunnelBtn.setAttribute("aria-checked", String(coopUi.tunnel));
      }
    });
    const addrInput = h("input", {
      class: "field coop-addr",
      readonly: true,
      placeholder: "Адрес появится после запуска комнаты",
      value: coopUi.address
    });
    const toggleRoom = async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      if (coopUi.busy) return;
      if (coopUi.active) {
        try {
          const info = await invoke("stop_coop_room");
          coopUi.active = info.active;
          coopUi.address = info.address;
          coopUi.status = info.status;
          renderPage();
        } catch (e) { toast(errorText(e), true); }
        return;
      }
      const parsedPort = Number(coopUi.port);
      if (!Number.isInteger(parsedPort) || parsedPort < 1 || parsedPort > 65535) {
        return toast("Введите корректный порт (1–65535)", true);
      }
      coopUi.busy = true;
      coopUi.status = coopUi.tunnel ? "Подключение к bore.pub…" : "Настройка UPnP и определение IP…";
      renderPage();
      try {
        const info = await invoke("start_coop_room", {
          localPort: parsedPort,
          tunnelMode: coopUi.tunnel
        });
        coopUi.active = info.active;
        coopUi.address = info.address;
        coopUi.status = info.status;
        toast(`Комната готова: ${info.address}`);
      } catch (e) {
        coopUi.status = errorText(e);
        toast(errorText(e), true);
      } finally {
        coopUi.busy = false;
        if (route === "coop") renderPage();
      }
    };
    const logBox = h("div", { class: "coop-log" },
      coopUi.logs.length
        ? coopUi.logs.map(entry => h("div", { class: entry.level || "info" }, `[${entry.time}] ${entry.message}`))
        : h("div", { class: "info" }, "Откройте мир для сети в Minecraft, укажите порт и нажмите «Создать комнату»."));
    const modeSwitch = h("div", { class: "coop-row" }, h("button", { type: "button", class: "btn", onclick: openCoopPackSyncModal }, "Код сборки для друга"), h("div", { class: "seg" },
      h("button", {
        type: "button",
        class: cloudUi.tab === "local" ? "on" : "",
        onclick: () => { cloudUi.tab = "local"; renderPage(); }
      }, "Локальная комната"),
      h("button", {
        type: "button",
        class: cloudUi.tab === "cloud" ? "on" : "",
        onclick: () => { cloudUi.tab = "cloud"; if (cloudUi.state !== "stopped") startCloudPolling(); renderPage(); }
      }, "Облачный сервер (GitHub Actions)")));
    if (cloudUi.tab === "cloud") {
      return [pageHead("Кооператив", modeSwitch), cloudCoopCard()];
    }
    return [
      pageHead("Кооператив", modeSwitch),
      h("div", { class: "coop-grid" },
        h("div", { class: "coop-card" },
          h("div", { class: "coop-row" },
            h("strong", {}, "Локальный порт мира:"),
            portInput,
            h("button", {
              class: coopUi.active ? "btn danger" : "btn primary",
              disabled: coopUi.busy,
              onclick: toggleRoom
            }, coopUi.busy ? "Подключение…" : coopUi.active ? "Остановить комнату" : "Создать комнату")),
          h("div", { class: "coop-row" },
            tunnelBtn,
            h("span", {}, "Режим туннеля (для серого IP / CGNAT через bore.pub)")),
          h("p", { class: "muted" }, `Статус: ${coopUi.status}`),
          h("div", { class: "coop-row" },
            addrInput,
            h("button", {
              class: "btn",
              disabled: !coopUi.address,
              onclick: () => navigator.clipboard.writeText(coopUi.address)
                .then(() => toast("IP для друга скопирован"), () => toast("Не удалось скопировать", true))
            }, "Скопировать IP для друга"))),
        h("div", { class: "coop-card" },
          h("strong", {}, "Лог подключений"),
          logBox))
    ];
  }

  function addAccount() {
    const nick = h("input", { class: "field", maxlength: "16", placeholder: "Steve", spellcheck: "false", autocomplete: "off" });
    openModal("Новый аккаунт", [h("label", {}, "Ник", nick)], "Добавить", () => {
      const name = nick.value.trim();
      if (!/^[A-Za-z0-9_]{3,16}$/.test(name)) return "От 3 до 16 символов: латинские буквы, цифры и _";
      if (state.accounts.some(a => a.name.toLowerCase() === name.toLowerCase())) return "Такой аккаунт уже есть";
      const created = { id: uid(), name };
      state.accounts.push(created);
      selectAccount(created.id);
    });
  }
  function selectAccount(id) {
    state.accountId = id;
    save(); showPlayer();
    if (route === "accounts") renderPage();
  }
  function headIcon(name) {
    const canvas = h("canvas", { class: "ico", width: 8, height: 8, "aria-hidden": "true" });
    paintHead(canvas, name);
    return canvas;
  }
  const ecoUi = {
    source: "modrinth",
    cfQuery: "",
    cfType: "mod",
    cfResults: [],
    cfFallback: false,
    cfTimer: null,
    health: [],
    news: [],
    homeLoaded: false
  };
  function refreshHomeWidgets() {
    if (ecoUi.homeLoaded || !tauri) return;
    ecoUi.homeLoaded = true;
    invoke("check_services_health").then(list => {
      ecoUi.health = Array.isArray(list) ? list : [];
      if (route === "home") renderPage();
    }).catch(() => {});
    invoke("fetch_mc_news").then(list => {
      ecoUi.news = Array.isArray(list) ? list : [];
      if (route === "home") renderPage();
    }).catch(() => {});
  }
  function homeEcosystemStrip() {
    refreshHomeWidgets();
    const strip = h("div", { class: "svc-strip" },
      (ecoUi.health.length ? ecoUi.health : [
        { name: "Mojang Auth", ok: false, latency_ms: 0 },
        { name: "Ely.by", ok: false, latency_ms: 0 },
        { name: "Modrinth API", ok: false, latency_ms: 0 },
        { name: "CurseForge API", ok: false, latency_ms: 0 }
      ]).map(s => h("span", { class: "svc-pill" },
        h("span", { class: `svc-dot ${s.ok ? "on" : ""}` }),
        `${s.name}${s.latency_ms ? ` · ${s.latency_ms} мс` : ""}`)));
    const newsBox = ecoUi.news.length
      ? h("div", { class: "news-grid" }, ecoUi.news.map(n =>
          h("div", { class: "news-card" },
            h("small", {}, `${n.version || "Minecraft"}${n.date ? ` · ${n.date}` : ""}`),
            h("strong", {}, n.title),
            h("p", {}, n.summary))))
      : null;
    return h("div", {}, strip, newsBox);
  }
  async function openMicrosoftLoginModal() {
    if (!tauri) return toast("Вход через Microsoft доступен в собранном приложении", true);
    let pollTimer = null;
    let prompt;
    try {
      prompt = await invoke("ms_device_begin");
    } catch (e) {
      return toast(errorText(e), true);
    }
    const statusText = h("p", { class: "muted" }, "Откройте страницу подтверждения в браузере и введите код ниже.");
    const uriText = String(prompt.verification_uri || "");
    openModal("Вход через Microsoft", [
      statusText,
      h("div", { class: "ms-code" }, prompt.user_code),
      h("div", { class: "coop-row" },
        h("button", {
          type: "button",
          class: "btn",
          onclick: () => navigator.clipboard?.writeText(prompt.user_code)
            .then(() => toast("Код скопирован"))
        }, "Скопировать код"),
        h("span", { class: "muted" }, uriText))
    ], "Закрыть", () => {
      if (pollTimer) clearInterval(pollTimer);
    });
    const waitMs = Math.max(3, Number(prompt.interval) || 5) * 1000;
    pollTimer = setInterval(async () => {
      try {
        const session = await invoke("ms_device_poll", { deviceCode: prompt.device_code });
        if (!session) return;
        clearInterval(pollTimer);
        const acc = {
          id: uid(),
          name: session.name,
          uuid: session.uuid,
          accessToken: session.access_token,
          skinUrl: session.skin_url || null,
          microsoft: true
        };
        state.accounts.push(acc);
        state.accountId = acc.id;
        save(); renderDock(); renderPage();
        toast(`Вход Microsoft выполнен: ${session.name}`);
      } catch (e) {
        clearInterval(pollTimer);
        statusText.textContent = errorText(e);
      }
    }, waitMs);
  }
  function pickOfflineTexture(kind) {
    const active = account();
    if (!active) return toast("Сначала выберите профиль", true);
    const input = document.createElement("input");
    input.type = "file";
    input.accept = "image/png,.png";
    input.onchange = () => {
      const file = input.files?.[0];
      if (!file) return;
      const reader = new FileReader();
      reader.onload = async () => {
        const raw = String(reader.result || "");
        try {
          const dataUrl = tauri
            ? await invoke("save_offline_texture", { accountId: active.id, kind, dataBase64: raw })
            : raw;
          if (kind === "skin") active.skinUrl = dataUrl;
          else active.capeUrl = dataUrl;
          save(); renderDock(); renderPage();
          toast(kind === "skin" ? "Скин обновлён на 3D-модели и для игры" : "Плащ сохранён для игры");
        } catch (e) {
          toast(errorText(e), true);
        }
      };
      reader.readAsDataURL(file);
    };
    input.click();
  }
  function importCurseForgeZipModal() {
    const pathInput = h("input", {
      class: "field",
      placeholder: "C:\\\\Users\\\\...\\\\curseforge-pack.zip"
    });
    openModal("Импорт сборки CurseForge (.zip)", [
      labeled("Путь к архиву с manifest.json", pathInput),
      h("p", { class: "muted" }, "Распакует overrides/ и скачает моды по projectID и fileID через защищённый клиент CurseForge.")
    ], "Импортировать", async () => {
      if (!tauri) return toast("Доступно только в собранном приложении", true);
      const zipPath = pathInput.value.trim();
      if (!zipPath) { toast("Укажите путь к ZIP-архиву", true); return false; }
      const created = {
        id: uid(),
        name: "Импорт CurseForge…",
        icon: null,
        version: "1.21.4",
        loader: "fabric",
        content: []
      };
      state.instances.push(created);
      state.instanceId = created.id;
      save(); renderDock();
      try {
        const res = await invoke("import_curseforge_zip", { instanceId: created.id, zipPath });
        created.name = res.title;
        created.version = res.mc_version;
        created.loader = res.loader;
        save(); renderDock(); renderPage();
        toast(`Сборка «${res.title}» импортирована (${res.downloaded} модов)`);
      } catch (e) {
        toast(errorText(e), true);
        return false;
      }
    });
  }
  function curseforgeCatalogPanel() {
    const searchInput = h("input", {
      class: "field coop-addr",
      placeholder: "Поиск по CurseForge (задержка 500 мс)…",
      value: ecoUi.cfQuery,
      oninput: e => {
        ecoUi.cfQuery = e.target.value;
        if (ecoUi.cfTimer) clearTimeout(ecoUi.cfTimer);
        ecoUi.cfTimer = setTimeout(async () => {
          if (!tauri) return;
          try {
            const active = instance();
            const hits = await invoke("search_curseforge_mods", {
              query: ecoUi.cfQuery,
              projectType: ecoUi.cfType,
              mcVersion: active?.version || null
            });
            ecoUi.cfResults = Array.isArray(hits) ? hits : [];
            ecoUi.cfFallback = ecoUi.cfResults.some(x => x.fallback_used);
            if (route === "catalog" && ecoUi.source === "curseforge") renderPage();
          } catch (err) {
            toast(errorText(err), true);
          }
        }, 500);
      }
    });
    const typeSelect = h("select", {
      class: "field",
      value: ecoUi.cfType,
      onchange: e => { ecoUi.cfType = e.target.value; }
    },
      h("option", { value: "mod", selected: ecoUi.cfType === "mod" }, "Моды"),
      h("option", { value: "modpack", selected: ecoUi.cfType === "modpack" }, "Сборки"),
      h("option", { value: "resourcepack", selected: ecoUi.cfType === "resourcepack" }, "Ресурспаки"),
      h("option", { value: "shader", selected: ecoUi.cfType === "shader" }, "Шейдеры"));
    const rows = ecoUi.cfResults.length
      ? h("div", { class: "rows" }, ecoUi.cfResults.map(hit =>
          h("div", { class: "row" },
            h("div", { class: "row-main" },
              h("h3", {}, hit.title),
              h("p", {}, `${hit.description || ""} (${hit.source})`)) )))
      : h("p", { class: "muted" }, "Введите название мода или импортируйте готовый .zip-архив CurseForge.");
    return h("div", { class: "coop-grid" },
      h("div", { class: "coop-card" },
        h("div", { class: "coop-row" }, searchInput, typeSelect,
          h("button", { type: "button", class: "btn", onclick: importCurseForgeZipModal }, "Импорт .zip CurseForge")),
        ecoUi.cfFallback && h("p", { class: "muted" }, "CurseForge временно ограничил частоту (429) — показаны результаты Modrinth."),
        rows));
  }

    function accountsPage() {
    return [pageHead("Аккаунты", h("button", { class: "btn primary", onclick: addAccount }, "Добавить аккаунт")),
      h("div", { class: "rows" }, state.accounts.map(a => {
        const active = a === account();
        return h("div", { class: active ? "row on" : "row" }, headIcon(a.name),
          h("div", { class: "row-main" }, h("h3", {}, a.name), h("p", {}, "Офлайн-аккаунт")),
          h("button", { class: active ? "btn" : "btn primary", disabled: active, onclick: () => selectAccount(a.id) }, active ? "Выбран" : "Выбрать"),
          h("button", { class: "btn icon", title: "Удалить", "aria-label": `Удалить ${a.name}`, disabled: state.accounts.length < 2, onclick: () => {
            state.accounts = state.accounts.filter(x => x !== a);
            selectAccount(active ? state.accounts[0].id : state.accountId);
          } }, svg("trash")));
      }))];
  }

  function settingsPage() {
    const s = state.settings, value = h("strong", {}, `${s.memory} ГБ`);
    const row = (title, text, ...controls) => h("div", { class: "setting" }, h("div", {}, h("h3", {}, title), h("p", {}, text)), h("div", { class: "controls" }, controls));
    const file = h("input", { type: "file", accept: "image/png,image/jpeg,image/webp", hidden: true, onchange: e => e.target.files[0] && pickBackground(e.target.files[0]) });
    return [pageHead("Настройки"), extraSettingsCards(), h("div", { class: "settings" },
      row("Память для игры", "Сколько оперативной памяти получит Minecraft.",
        h("input", { type: "range", min: "2", max: "16", step: "1", value: String(s.memory), "aria-label": "Память в гигабайтах", oninput: e => {
          s.memory = Number(e.target.value); value.textContent = `${s.memory} ГБ`; save();
        } }), value),
      row("Фон главного экрана", s.background ? "Стоит ваша картинка." : "Стоит встроенная долина.",
        file, h("button", { class: "btn", onclick: () => file.click() }, "Выбрать картинку"),
        s.background && h("button", { class: "btn", onclick: () => { s.background = null; save(); showBackground(); renderPage(); } }, "Вернуть встроенный")),
      row("Движение фона", "Картинка медленно плывёт из стороны в сторону.",
        h("button", { class: "switch", role: "switch", "aria-label": "Движение фона", "aria-checked": String(s.animateBackground), onclick: e => {
          s.animateBackground = !s.animateBackground;
          e.currentTarget.setAttribute("aria-checked", String(s.animateBackground));
          $("hero-bg").classList.toggle("pan", s.animateBackground);
          save();
        } })),
      row("Папка лаунчера", "Сборки и файл настроек.", h("button", { class: "btn", onclick: () => openFolder() }, "Открыть")))];
  }

  const PAGES = {
    home: { title: "Главная" },
    installs: { title: "Установки", view: installsPage },
    servers: { title: "Сервера", view: serversPage },
    catalog: { title: "Каталог модов", view: catalogPage },
    coop: { title: "Кооператив", view: coopPage },
    accounts: { title: "Аккаунты", view: accountsPage },
    settings: { title: "Настройки", view: settingsPage }
  };
  let route = "home";
  const trail = ["home"];
  let position = 0;

  function renderPage() {
    const home = route === "home";
    $("page-home").hidden = !home;
    other.hidden = home;
    if (viewer) viewer.renderPaused = !home || document.hidden;
    if (!home) other.replaceChildren(...PAGES[route].view());
    else other.replaceChildren();
    refreshInstallButtons();
  }
  function showRoute() {
    route = trail[position];
    $("crumb").textContent = PAGES[route].title;
    $("nav-back").disabled = position === 0;
    $("nav-forward").disabled = position === trail.length - 1;
    for (const item of document.querySelectorAll(".menu-item")) {
      const on = item.dataset.route === route;
      item.classList.toggle("on", on);
      if (on) item.setAttribute("aria-current", "page"); else item.removeAttribute("aria-current");
    }
    other.scrollTop = 0;
    renderPage();
  }
  function go(name) {
    if (name === route) return;
    trail.splice(position + 1);
    trail.push(name);
    position = trail.length - 1;
    showRoute();
  }

  /* ---------- Старт ---------- */
  function wire() {
    const item = name => h("button", { class: "menu-item", "data-route": name, onclick: () => go(name) }, sprite(name), PAGES[name].title);
    $("menu").append(...["home", "installs", "servers", "catalog", "coop"].map(item));
    $("menu-bottom").append(...["accounts", "settings"].map(item));
    $("nav-back").onclick = () => { position--; showRoute(); };
    $("nav-forward").onclick = () => { position++; showRoute(); };

    const win = tauri?.window?.getCurrentWindow();
    for (const id of ["win-min", "win-max", "win-close"]) $(id).hidden = !win;
    if (win) {
      const report = e => toast(errorText(e), true);
      $("win-min").onclick = () => win.minimize().catch(report);
      $("win-max").onclick = () => win.toggleMaximize().catch(report);
      $("win-close").onclick = () => win.close().catch(report);
      addEventListener("contextmenu", e => { if (!e.target.closest("input")) e.preventDefault(); });
    }

    $("tb-folder").onclick = () => openFolder();
    $("tool-folder").onclick = () => openFolder(instance()?.id);
    $("tool-edit").onclick = () => instance() && editInstance(instance());
    $("tool-new").onclick = () => editInstance();
    $("instance-picker").onclick = e => openInstanceMenu(e.currentTarget);
    $("player-card").onclick = e => openPopover(e.currentTarget, [
      ...state.accounts.map(a => ({ label: a.name, icon: headIcon(a.name), on: a === account(), run: () => selectAccount(a.id) })),
      { label: "Добавить аккаунт…", run: addAccount }
    ]);
    play.onclick = launch;

    for (const b of $("popular-tabs").children) b.onclick = () => {
      stripType = b.dataset.type;
      for (const x of $("popular-tabs").children) x.classList.toggle("on", x === b);
      renderStrip();
    };
    const scroll = step => $("strip").scrollBy({ left: step * 500, behavior: "smooth" });
    $("strip-prev").onclick = () => scroll(-1);
    $("strip-next").onclick = () => scroll(1);
    $("strip").addEventListener("wheel", e => {
      if (e.deltaY && !e.deltaX) { $("strip").scrollLeft += e.deltaY; e.preventDefault(); }
    }, { passive: false });
    document.addEventListener("visibilitychange", () => { if (viewer) viewer.renderPaused = route !== "home" || document.hidden; });
  }

  async function firstInstance() {
    if (state.instances.length || state.instanceId) return;
    let version = "1.21.4";
    try { version = (await getVersions()).latest.release; } catch { /* без сети берём известную версию */ }
    if (state.instances.length) return;
    const created = { id: uid(), name: `Minecraft ${version}`, version, loader: "vanilla", icon: null, projectId: null, content: [] };
    state.instances.push(created);
    state.instanceId = created.id;
    save(); renderDock(); renderPage();
  }

  async function start() {
    paintBlock($("brand-icon"), "vanilla");
    await load();
    wire();
    createViewer();
    renderDock();
    showRoute();
    showPlayer();
    renderStrip();
    showBackground();
    firstInstance();
  }
  start();
})();
