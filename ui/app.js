"use strict";
(() => {
  const T = window.__TAURI__;
  const invoke = (cmd, args) => T.core.invoke(cmd, args);
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => [...r.querySelectorAll(s)];
  const root = document.documentElement;

  /** Strings become text nodes, so page content never reaches innerHTML. */
  const h = (tag, props = {}, ...kids) => {
    const el = document.createElement(tag);
    for (const [k, v] of Object.entries(props)) {
      if (k === "class") el.className = v;
      else if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
      else if (v !== false && v != null) el.setAttribute(k, v);
    }
    for (const kid of kids.flat()) if (kid != null) el.append(kid);
    return el;
  };

  let S = null;
  let tool = null;
  let info = {};
  const jobs = new Map();
  // Job events can arrive before the add_download reply that gives the job its id.
  const early = new Map();
  const LOG_MAX = 3000;

  // The WebView shows browser UI (context menu, reload and print shortcuts) that makes the app look like a web page. Text fields keep their menu for cut, copy and paste.
  const editable = (el) =>
    !!el?.closest?.(
      'textarea, input:not([type="range"]):not([type="checkbox"]):not([type="button"])',
    );
  addEventListener(
    "contextmenu",
    (e) => {
      if (!editable(e.target)) e.preventDefault();
    },
    true,
  );
  addEventListener(
    "keydown",
    (e) => {
      const k = e.key.toLowerCase();
      const mod = e.ctrlKey || e.metaKey;
      const blocked =
        k === "f5" ||
        k === "f12" ||
        k === "f7" ||
        (mod &&
          [
            "r",
            "p",
            "s",
            "u",
            "f",
            "g",
            "j",
            "o",
            "d",
            "+",
            "-",
            "=",
            "0",
          ].includes(k)) ||
        (mod && e.shiftKey && ["i", "j", "c", "r", "p", "s"].includes(k)) ||
        (e.altKey && (k === "arrowleft" || k === "arrowright" || k === "home"));
      if (blocked) e.preventDefault();
    },
    true,
  );
  addEventListener(
    "wheel",
    (e) => {
      if (e.ctrlKey) e.preventDefault();
    },
    { passive: false },
  );
  addEventListener("dragstart", (e) => e.preventDefault());
  // A dropped file would otherwise replace the page with the file.
  addEventListener("dragover", (e) => e.preventDefault());
  addEventListener("drop", (e) => e.preventDefault());

  // Glow width is 40 px at setting 1 and 340 px at setting 100, and the height is 3/4 of the width. Setting 0 hides the glow.
  function applyGlow() {
    const r = 40 + S.glow * 3;
    root.style.setProperty("--glow-w", r + "px");
    root.style.setProperty("--glow-h", r * 0.75 + "px");
    root.style.setProperty("--glow-on", S.glow > 0 ? 1 : 0);
  }
  let glassTimer;
  function applyGlass() {
    root.style.setProperty("--glass", S.glass);
    clearTimeout(glassTimer);
    glassTimer = setTimeout(async () => {
      if (!info.native_glass) return;
      try {
        root.classList.toggle(
          "native",
          await invoke("set_glass", { glass: S.glass }),
        );
      } catch {}
    }, 120);
  }

  let rafId = 0;
  document.addEventListener(
    "pointermove",
    (e) => {
      if (rafId || S?.glow === 0) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        const g = e.target.closest?.(".glass");
        if (!g) return;
        const r = g.getBoundingClientRect();
        g.style.setProperty("--mx", e.clientX - r.left + "px");
        g.style.setProperty("--my", e.clientY - r.top + "px");
      });
    },
    { passive: true },
  );

  let saveTimer;
  function saveSoon() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(
      () =>
        invoke("save_settings", { settings: S }).catch((e) =>
          addLog("Error: could not save settings: " + e),
        ),
      350,
    );
  }
  let cookieTimer;
  function saveCookiesSoon() {
    clearTimeout(cookieTimer);
    cookieTimer = setTimeout(
      () =>
        invoke("save_cookies", { text: $("#cookies").value }).catch(() => {}),
      500,
    );
  }

  function moveThumb(btn) {
    const th = $("#thumb");
    th.style.width = btn.offsetWidth + "px";
    th.style.transform = `translateX(${btn.offsetLeft}px)`;
  }
  function showTab(name) {
    $$("#tabs button").forEach((b) => {
      const on = b.dataset.tab === name;
      b.classList.toggle("on", on);
      b.setAttribute("aria-selected", on);
      if (on) moveThumb(b);
    });
    $$(".view").forEach((v) => v.classList.toggle("on", v.id === "v-" + name));
    if (name === "activity") {
      const l = $("#log");
      l.scrollTop = l.scrollHeight;
    }
  }
  $("#tabs").addEventListener("click", (e) => {
    const b = e.target.closest("button");
    if (b) showTab(b.dataset.tab);
  });
  addEventListener("resize", () => moveThumb($("#tabs button.on")));

  const win = T.window.getCurrentWindow();
  $("#wMin").onclick = () => win.minimize();
  $("#wMax").onclick = () => win.toggleMaximize();
  $("#wClose").onclick = () => win.close();
  $("#repoLink").onclick = (e) => {
    e.preventDefault();
    invoke("open_url", { url: "https://github.com/deb0x7/instad" });
  };
  $("#cookieInfo").onclick = () =>
    invoke("open_url", { url: "https://github.com/deb0x7instad#cookies" });

  const logEl = $("#log");
  function addLog(line) {
    const atEnd =
      logEl.scrollHeight - logEl.scrollTop - logEl.clientHeight < 40;
    const d = h("div", {}, String(line));
    if (/^Error|ERROR/.test(line)) d.className = "e";
    else if (/^Warning/.test(line)) d.className = "w";
    else if (/^(Saved|yt-dlp updated)/.test(line)) d.className = "g";
    logEl.append(d);
    while (logEl.childElementCount > LOG_MAX) logEl.firstChild.remove();
    if (atEnd) logEl.scrollTop = logEl.scrollHeight;
  }
  $("#clearLog").onclick = () => (logEl.textContent = "");
  $("#copyLog").onclick = async () => {
    try {
      await navigator.clipboard.writeText(logEl.innerText);
    } catch {}
  };

  const hue = (s) => {
    let x = 0;
    for (const c of s) x = (x * 31 + c.charCodeAt(0)) % 360;
    return x;
  };
  const siteOf = (u) => {
    try {
      return new URL(u.trim()).hostname.replace(/^www\./, "");
    } catch {
      return "link";
    }
  };
  const ACTIVE = new Set([
    "Queued",
    "Preparing",
    "Downloading",
    "Processing",
    "Post-processing",
  ]);

  function createJob(id, config) {
    const site = siteOf(config.urls[0]);
    const j = {
      id,
      config,
      status: "Queued",
      progress: 0,
      speed: "",
      eta: "",
      title: config.urls[0],
      item: "",
      file: "",
      error: "",
    };
    const av = h(
      "div",
      { class: "av", style: `--h:${hue(site)}` },
      site[0] || "?",
    );
    j.ui = {
      title: h("div", { class: "title" }),
      meta: h("div", { class: "meta" }),
      state: h("div", { class: "state" }),
      fill: h("div", { class: "fill" }),
      pct: h("div", { class: "pct" }),
      acts: h("div", { class: "acts" }),
      err: h("div", { class: "errline", hidden: true }),
    };
    j.el = h(
      "div",
      { class: "job glass" },
      av,
      j.ui.title,
      j.ui.state,
      j.ui.meta,
      h(
        "div",
        { class: "prog" },
        h("div", { class: "track" }, j.ui.fill),
        j.ui.pct,
      ),
      j.ui.acts,
      j.ui.err,
    );
    j.ui.title.title = config.urls.join("\n");
    $("#queue").prepend(j.el);
    jobs.set(id, j);
    renderJob(j);
    return j;
  }

  function renderJob(j) {
    const { ui } = j;
    const s = j.status;
    j.el.dataset.s = s;
    j.el.classList.toggle(
      "active",
      ["Downloading", "Processing", "Post-processing"].includes(s),
    );
    ui.title.textContent =
      j.title.length > 110 ? j.title.slice(0, 107) + "…" : j.title;
    const extra =
      j.config.urls.length > 1 ? `${j.config.urls.length} links` : "";
    ui.meta.textContent = [
      siteOf(j.config.urls[0]),
      j.config.format_preset,
      j.item && `item ${j.item}`,
      extra,
    ]
      .filter(Boolean)
      .join("  ·  ");
    ui.state.textContent = s;
    ui.fill.style.width = Math.max(0, Math.min(100, j.progress)) + "%";
    ui.pct.textContent =
      s === "Complete"
        ? "100%"
        : ACTIVE.has(s) && j.progress > 0
          ? [Math.floor(j.progress) + "%", j.speed, j.eta && "ETA " + j.eta]
              .filter(Boolean)
              .join("  ")
          : "";
    ui.err.hidden = !j.error;
    ui.err.textContent = j.error;

    ui.acts.replaceChildren();
    if (ACTIVE.has(s))
      ui.acts.append(
        btn("Cancel", () => invoke("cancel_download", { id: j.id }), "danger"),
      );
    if (s === "Complete")
      ui.acts.append(
        btn("Show", () =>
          invoke("reveal", { path: j.file || j.config.save_dir }),
        ),
      );
    if (s === "Failed" || s === "Cancelled")
      ui.acts.append(btn("Retry", () => openSheet(j.config, j.id)));
    if (!ACTIVE.has(s))
      ui.acts.append(
        btn("Remove", () => {
          j.el.remove();
          jobs.delete(j.id);
          updateBusy();
        }),
      );
  }
  const btn = (text, fn, cls = "") =>
    h("button", { class: "btn sm " + cls, type: "button", onclick: fn }, text);

  function applyJobEvent(u) {
    const j = jobs.get(u.id);
    if (!j) {
      (early.get(u.id) || early.set(u.id, []).get(u.id)).push(u);
      return;
    }
    if (u.status != null) j.status = u.status;
    if (u.progress != null) j.progress = u.progress;
    if (u.speed != null) j.speed = u.speed;
    if (u.eta != null) j.eta = u.eta;
    if (u.title) j.title = u.title;
    if (u.item) j.item = u.item;
    if (u.file) j.file = u.file;
    if (u.error != null) j.error = u.error;
    if (u.status === "Queued" || u.status === "Preparing") {
      j.error = "";
    }
    renderJob(j);
    updateBusy();
  }

  function updateBusy() {
    const n = [...jobs.values()].filter((j) => ACTIVE.has(j.status)).length;
    $("#busyPill").hidden = n === 0;
    $("#busyText").textContent = n === 1 ? "1 download" : n + " downloads";
  }

  const scrim = $("#scrim");
  let replaceId = null;
  function openSheet(cfg = {}, replacing = null, prefill = "") {
    replaceId = replacing;
    $("#urls").value = (cfg.urls || (prefill ? [prefill] : [])).join("\n");
    $("#preset").value = cfg.format_preset || S.format_preset;
    $("#dir").value = cfg.save_dir || S.save_dir;
    $("#playlist").checked = cfg.download_playlist ?? S.download_playlist;
    $("#thumb2").checked = cfg.write_thumbnail ?? S.write_thumbnail;
    $("#pattern").value = cfg.filename_pattern || S.filename_pattern;
    $("#sheetErr").hidden = true;
    scrim.hidden = false;
    setTimeout(() => $("#urls").focus(), 30);
  }
  const closeSheet = () => {
    scrim.hidden = true;
  };
  $("#addBtn").onclick = () => openSheet();
  $("#cancelSheet").onclick = closeSheet;
  scrim.addEventListener("mousedown", (e) => {
    if (e.target === scrim) closeSheet();
  });
  $("#browse").onclick = async () => {
    const p = await invoke("pick_folder");
    if (p) $("#dir").value = p;
  };
  $("#setBrowse").onclick = async () => {
    const p = await invoke("pick_folder");
    if (p) {
      $("#setDir").value = p;
      S.save_dir = p;
      saveSoon();
    }
  };

  $("#sheet").addEventListener("submit", async (e) => {
    e.preventDefault();
    const urls = $("#urls")
      .value.split(/\r?\n/)
      .map((x) => x.trim())
      .filter(Boolean);
    const err = $("#sheetErr");
    if (!urls.length) {
      err.textContent = "Paste at least one link.";
      err.hidden = false;
      return;
    }
    const bad = urls.find((u) => !/^https?:\/\//i.test(u));
    if (bad) {
      err.textContent =
        "That doesn't look like a web link: " + bad.slice(0, 80);
      err.hidden = false;
      return;
    }
    const config = {
      urls,
      save_dir: $("#dir").value.trim() || S.save_dir,
      format_preset: $("#preset").value,
      filename_pattern: $("#pattern").value.trim() || S.filename_pattern,
      download_playlist: $("#playlist").checked,
      write_thumbnail: $("#thumb2").checked,
    };
    Object.assign(S, {
      save_dir: config.save_dir,
      format_preset: config.format_preset,
      download_playlist: config.download_playlist,
      write_thumbnail: config.write_thumbnail,
    });
    $("#setDir").value = S.save_dir;
    saveSoon();
    try {
      const id = await invoke("add_download", { config });
      if (replaceId != null) {
        jobs.get(replaceId)?.el.remove();
        jobs.delete(replaceId);
      }
      createJob(id, config);
      for (const u of early.get(id) || []) applyJobEvent(u);
      early.delete(id);
      closeSheet();
      showTab("downloads");
      updateBusy();
    } catch (ex) {
      err.textContent = String(ex);
      err.hidden = false;
    }
  });

  addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !scrim.hidden) closeSheet();
  });
  // Pasting a link anywhere outside a text field opens the dialog with that link filled in.
  addEventListener("paste", (e) => {
    if (
      !scrim.hidden ||
      /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName)
    )
      return;
    const text = (e.clipboardData?.getData("text") || "").trim();
    if (/^https?:\/\//i.test(text)) {
      e.preventDefault();
      openSheet({}, null, text);
    }
  });

  function renderTool() {
    if (!tool) return;
    const busy = tool.state === "installing" || tool.state === "updating";
    $("#ytVer").textContent = tool.version
      ? "yt-dlp " + tool.version
      : tool.state === "error"
        ? "Not available"
        : "Checking…";
    $("#ytMsg").textContent =
      [
        tool.message,
        { system: "(from PATH)", custom: "(custom path)" }[tool.source],
      ]
        .filter(Boolean)
        .join(" ") +
      (tool.progress != null &&
      (tool.state === "installing" || tool.state === "updating")
        ? " " + Math.floor(tool.progress) + "%"
        : "");
    $("#updBtn").disabled = busy;
    const bar = $("#updBar");
    bar.hidden = !(busy && tool.progress != null);
    bar.firstElementChild.style.width = (tool.progress || 0) + "%";

    const list = [];
    const pct = (p) => (p != null ? " " + Math.floor(p) + "%" : "");
    if (
      tool.state === "installing" ||
      (tool.state === "updating" && !tool.version)
    ) {
      list.push({
        key: "ytdlp",
        text: "Setting up yt-dlp…" + pct(tool.progress),
        progress: tool.progress ?? 3,
      });
    } else if (tool.state === "error" && !tool.version) {
      list.push({
        key: "ytdlp",
        cls: "bad",
        text: tool.message,
        action: { label: "Try again", fn: () => invoke("check_ytdlp_update") },
      });
    } else if (tool.state === "updating") {
      list.push({
        key: "ytdlp",
        text: tool.message + pct(tool.progress),
        progress: tool.progress,
      });
    }
    for (const [name, hp] of Object.entries(info.helpers || {})) {
      const label = HELPER_LABEL[name] || name;
      if (hp.state === "installing")
        list.push({
          key: name,
          text: `Setting up ${label}…` + pct(hp.progress),
          progress: hp.progress ?? 3,
        });
      else if (hp.state === "error")
        list.push({
          key: name,
          cls: "bad",
          text: `Could not set up ${label}: ${hp.message}`,
          action: {
            label: "Try again",
            fn: () => invoke("install_helper", { name }),
          },
        });
      else if (hp.state === "missing" && !hp.can_install)
        list.push({ key: name, cls: "warn", text: `${label}: ${hp.message}` });
    }
    syncBanners(list);
    renderHelpers();
  }
  $("#updBtn").onclick = () => invoke("check_ytdlp_update");

  const HELPER_LABEL = { ffmpeg: "ffmpeg", deno: "Deno" };

  /** Rebuilding a banner on every progress event restarts its bar animation, so existing banners are updated in place and matched by key. */
  const bannerEls = new Map();
  function syncBanners(list) {
    const box = $("#banners");
    const keep = new Set(list.map((x) => x.key));
    for (const [k, el] of bannerEls)
      if (!keep.has(k)) {
        el.remove();
        bannerEls.delete(k);
      }
    for (const it of list) {
      let el = bannerEls.get(it.key);
      if (!el) {
        el = h(
          "div",
          { class: "banner" },
          h(
            "div",
            { class: "grow" },
            h("span", { class: "t" }),
            h("div", { class: "bar" }, h("i")),
          ),
          h("span", { class: "act" }),
        );
        el._act = "";
        box.append(el);
        bannerEls.set(it.key, el);
      }
      el.className = "banner " + (it.cls || "");
      el.querySelector(".t").textContent = it.text;
      const bar = el.querySelector(".bar");
      bar.hidden = it.progress == null;
      el.querySelector(".bar i").style.width = (it.progress || 0) + "%";
      const want = it.action ? it.action.label : "";
      if (el._act !== want) {
        const slot = el.querySelector(".act");
        slot.replaceChildren();
        if (it.action) slot.append(btn(it.action.label, it.action.fn));
        el._act = want;
      }
    }
  }
  function renderHelpers() {
    const rows = {
      ffmpeg: ["#ffName", "#ffMsg", "#ffBtn", "#ffBar"],
      deno: ["#dnName", "#dnMsg", "#dnBtn", "#dnBar"],
    };
    for (const [name, [n, m, bt, br]] of Object.entries(rows)) {
      const hp = (info.helpers || {})[name];
      if (!hp) continue;
      const busy = hp.state === "installing" || hp.state === "checking";
      const label = HELPER_LABEL[name];
      $(n).textContent =
        hp.state === "ready"
          ? hp.version
            ? `${label} ${hp.version}`
            : label
          : hp.state === "installing"
            ? "Downloading…"
            : hp.state === "checking"
              ? "Checking…"
              : hp.state === "missing"
                ? "Not installed"
                : "Failed";
      $(m).textContent =
        hp.message +
        (hp.state === "installing" && hp.progress != null
          ? " " + Math.floor(hp.progress) + "%"
          : "");
      const b2 = $(bt);
      const system = hp.state === "ready" && hp.source === "system";
      b2.hidden = !hp.can_install && hp.state !== "ready";
      b2.disabled = busy || system;
      b2.title = system
        ? "Instad does not update copies it did not download"
        : "";
      b2.textContent =
        hp.state === "missing" || hp.state === "error"
          ? "Download"
          : "Check for updates";
      b2.onclick = () => invoke("install_helper", { name });
      $(br).hidden = !(hp.state === "installing" && hp.progress != null);
      $(br).firstElementChild.style.width = (hp.progress || 0) + "%";
    }
  }

  function fillSettings() {
    $("#glass").value = Math.round(S.glass * 100);
    $("#glow").value = S.glow;
    $("#autoUpdate").checked = S.auto_update;
    $("#ytPath").value = S.ytdlp_path;
    $("#setDir").value = S.save_dir;
    $("#setPattern").value = S.filename_pattern;
    $("#setParallel").textContent = S.max_parallel;
    $("#setSpeed").value = S.speed_limit_mbps;
    $("#setSkip").checked = S.skip_existing;
    $("#aboutVer").textContent = "Instad " + info.version;
  }
  $("#glass").addEventListener("input", (e) => {
    S.glass = e.target.value / 100;
    applyGlass();
    saveSoon();
  });
  $("#glow").addEventListener("input", (e) => {
    S.glow = +e.target.value;
    applyGlow();
    saveSoon();
  });
  const bind = (sel, key, ev = "input", get = (el) => el.value) =>
    $(sel).addEventListener(ev, (e) => {
      S[key] = get(e.target);
      saveSoon();
    });
  bind("#autoUpdate", "auto_update", "change", (el) => el.checked);
  bind("#ytPath", "ytdlp_path");
  bind("#setDir", "save_dir");
  bind("#setPattern", "filename_pattern");
  bind("#setSpeed", "speed_limit_mbps");
  bind("#setSkip", "skip_existing", "change", (el) => el.checked);
  const par = (d) => {
    S.max_parallel = Math.max(1, Math.min(8, S.max_parallel + d));
    $("#setParallel").textContent = S.max_parallel;
    saveSoon();
  };
  $("#parDown").onclick = () => par(-1);
  $("#parUp").onclick = () => par(1);
  $("#cookies").addEventListener("input", saveCookiesSoon);

  async function boot() {
    const st = await invoke("get_state");
    S = st.settings;
    tool = st.tool;
    info = st;
    root.dataset.platform = st.platform;
    if (st.native_glass) root.classList.add("native");
    $("#preset").replaceChildren(
      ...st.presets.map((p) => h("option", { value: p }, p)),
    );
    $("#cookies").value = st.cookies;
    applyGlass();
    applyGlow();
    fillSettings();
    renderTool();
    showTab("downloads");

    await T.event.listen("job", (e) => applyJobEvent(e.payload));
    await T.event.listen("log", (e) => addLog(e.payload));
    await T.event.listen("tool", (e) => {
      tool = e.payload;
      renderTool();
    });
    await T.event.listen("helper", (e) => {
      const { name, ...rest } = e.payload;
      info.helpers = { ...(info.helpers || {}), [name]: rest };
      renderTool();
    });

    addLog("Ready. Paste any link supported by yt-dlp.");
    requestAnimationFrame(() => {
      moveThumb($("#tabs button.on"));
      invoke("app_ready");
    });
    applyGlass();
  }
  boot().catch((e) => {
    document.body.prepend(
      h("pre", { style: "padding:20px;color:#f88" }, "Failed to start: " + e),
    );
    invoke("app_ready").catch(() => {});
  });
})();
