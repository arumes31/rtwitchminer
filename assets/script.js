"use strict";

const $ = (id) => document.getElementById(id);
const store = {
    get: (k, d) => localStorage.getItem(k) ?? d,
    set: (k, v) => localStorage.setItem(k, v),
};

const fmt = new Intl.NumberFormat();
const compact = new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 });
const DAY = 86400000;
const { refresh, daysAgo } = document.documentElement.dataset;
// the tooltip is built as an HTML string: text from the analytics file must not become markup
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const REFRESH_MS = refresh > 0 ? Number(refresh) : 300000;

const state = {
    streamers: [],
    current: store.get("selectedStreamer", null),
    sort: store.get("sort", "last_activity:desc"),
    days: parseInt(store.get("rangeDays", String(daysAgo))),
    annotations: store.get("annotations", "true") === "true",
    data: null,
    dataTimer: null,
    loaded: false,
    seq: 0, // bumped per load; an older response is dropped
};

function cssVar(name) {
    return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

function isoDate(d) {
    const p = (n) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

function ago(ms) {
    if (!ms) return "never";
    const s = Math.max(0, (Date.now() - ms) / 1000);
    if (s < 60) return "just now";
    if (s < 3600) return `${Math.floor(s / 60)}m ago`;
    if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
    if (s < 86400 * 30) return `${Math.floor(s / 86400)}d ago`;
    return new Date(ms).toLocaleDateString();
}

const displayName = (file) => file.replace(/\.json$/, "");

// ---------- chart ----------

const chart = new ApexCharts($("chart"), {
    series: [],
    chart: {
        type: "area",
        height: 380,
        background: "transparent",
        fontFamily: "inherit",
        zoom: { type: "x", enabled: true, autoScaleYaxis: true },
        toolbar: { tools: { download: false, pan: false }, autoSelected: "zoom" },
        animations: { enabled: false },
    },
    dataLabels: { enabled: false },
    stroke: { curve: "straight", width: 2 },
    markers: { size: 0, hover: { size: 4 } },
    fill: { type: "gradient", gradient: { opacityFrom: 0.35, opacityTo: 0, stops: [0, 95] } },
    grid: { strokeDashArray: 4, padding: { left: 8, right: 8 } },
    xaxis: { type: "datetime", labels: { datetimeUTC: false }, tooltip: { enabled: false } },
    yaxis: { labels: { formatter: (v) => compact.format(v) } },
    tooltip: {
        shared: false,
        custom: ({ seriesIndex, dataPointIndex, w }) => {
            const p = w.config.series[seriesIndex].data[dataPointIndex];
            const when = new Date(p.x).toLocaleString();
            return `<div class="apexcharts-tooltip-title">${when}</div>
                <div style="padding:6px 10px"><b>${fmt.format(p.y)}</b> points<br>
                <span style="opacity:.75">${esc(p.z || "")}</span></div>`;
        },
    },
    noData: { text: "Loading…" },
});

function themeChart() {
    const dark = document.documentElement.dataset.theme === "dark";
    chart.updateOptions({
        theme: { mode: dark ? "dark" : "light" },
        colors: [cssVar("--accent")],
        chart: { foreColor: cssVar("--muted") },
        grid: { borderColor: cssVar("--border") },
        tooltip: { theme: dark ? "dark" : "light" },
    }, false, false);
}

function drawAnnotations() {
    const list = state.annotations && state.data ? state.data.annotations || [] : [];
    chart.updateOptions({ annotations: { xaxis: list } }, false, false);
}

// ---------- streamers ----------

function sortedFiltered() {
    const [field, dir] = state.sort.split(":");
    const q = $("filter").value.trim().toLowerCase();
    return state.streamers
        .filter((s) => !q || s.name.toLowerCase().includes(q))
        .sort((a, b) => (a[field] > b[field] ? 1 : a[field] < b[field] ? -1 : 0) * (dir === "asc" ? 1 : -1));
}

function renderList() {
    const ul = $("streamers");
    ul.replaceChildren();
    const list = sortedFiltered();
    if (!list.length) {
        const li = document.createElement("li");
        li.className = "empty";
        li.textContent = state.streamers.length ? "No channel matches." : "No analytics yet.";
        ul.append(li);
        return;
    }
    const showPoints = state.sort.startsWith("points") || state.sort.startsWith("name");
    for (const s of list) {
        const li = document.createElement("li");
        li.setAttribute("role", "option");
        li.setAttribute("aria-selected", String(s.name === state.current));
        li.title = `${fmt.format(s.points)} points · last activity ${ago(s.last_activity)}`;
        const dot = document.createElement("span");
        dot.className = "dot" + (Date.now() - s.last_activity < DAY ? " recent" : "");
        const name = document.createElement("span");
        name.className = "name";
        name.textContent = displayName(s.name);
        const meta = document.createElement("span");
        meta.className = "meta";
        meta.textContent = showPoints ? compact.format(s.points) : ago(s.last_activity);
        li.append(dot, name, meta);
        li.addEventListener("click", () => select(s.name));
        ul.append(li);
    }
}

function renderTotals() {
    const total = state.streamers.reduce((n, s) => n + (s.points || 0), 0);
    const active = state.streamers.filter((s) => Date.now() - s.last_activity < DAY).length;
    $("total-points").textContent = compact.format(total);
    $("total-points").title = fmt.format(total);
    $("active-count").textContent = `${active} / ${state.streamers.length}`;
}

async function loadStreamers() {
    try {
        const res = await fetch("streamers");
        state.streamers = await res.json();
    } catch {
        return;
    }
    const before = state.current;
    if (!state.streamers.some((s) => s.name === state.current)) {
        state.current = sortedFiltered()[0]?.name ?? null;
    }
    renderTotals();
    renderList();
    if (state.current !== before) loadData(); // a channel appeared or the stored one is gone
}

function select(name) {
    state.current = name;
    store.set("selectedStreamer", name);
    $("sidebar").classList.remove("open");
    renderList();
    loadData();
}

// ---------- range ----------

// the inputs already hold local YYYY-MM-DD strings; send them as they are
function range() {
    return { start: $("start").value, end: $("end").value || isoDate(new Date()) };
}

function applyPreset(days) {
    state.days = days;
    store.set("rangeDays", String(days));
    const end = new Date();
    $("end").value = isoDate(end);
    $("start").value = days > 0 ? isoDate(new Date(end - days * DAY)) : "";
    markPreset();
    loadData();
}

function markPreset() {
    for (const b of $("presets").querySelectorAll("button")) {
        b.setAttribute("aria-pressed", String(parseInt(b.dataset.days) === state.days));
    }
}

// ---------- data ----------

async function loadData() {
    clearTimeout(state.dataTimer);
    state.loaded = true;
    const seq = ++state.seq;
    const name = state.current;
    if (!name) {
        $("title").textContent = "No channels yet";
        $("subtitle").textContent = "Points appear here once the miner records them.";
        chart.updateSeries([]);
        return;
    }
    $("title").textContent = displayName(name);
    const { start, end } = range();
    const q = new URLSearchParams();
    if (state.days > 0) {
        // a preset is the last N × 24 h up to now, worked out by the server on every load
        q.set("days", state.days);
    } else if (state.days < 0) {
        // custom dates: local day bounds, so a day ends at the user's midnight, not UTC's
        q.set("to", new Date(`${end}T23:59:59.999`).getTime());
        if (start) q.set("from", new Date(`${start}T00:00:00`).getTime());
    } // "All" sends nothing: from the beginning until now
    try {
        const res = await fetch(`json/${encodeURIComponent(name)}?${q}`);
        const data = await res.json();
        if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
        if (seq !== state.seq) return; // a newer load started meanwhile
        state.data = data;
        render(data);
    } catch (e) {
        if (seq !== state.seq) return;
        $("subtitle").textContent = `Could not load data: ${e.message || e}`;
    }
    state.dataTimer = setTimeout(loadData, REFRESH_MS);
}

function render(data) {
    const series = data.series || [];
    chart.updateSeries([{ name: displayName(state.current), data: series }]);
    drawAnnotations();

    const info = state.streamers.find((s) => s.name === state.current);
    const real = series.filter((p) => p.z !== "No Stream");
    const last = real[real.length - 1];
    // the balance at the end of the range: includes the flat "No Stream" fallback of quiet ranges
    const end = series[series.length - 1];
    const balance = end ? end.y : info?.points;
    $("stat-balance").textContent = balance != null ? fmt.format(balance) : "–";

    // start from the balance before the range, so the first event in it counts too
    const opening = data.previous ?? real[0]?.y;
    const change = last ? last.y - opening : 0;
    const el = $("stat-change");
    el.textContent = real.length ? (change > 0 ? "+" : "") + fmt.format(change) : "–";
    el.className = change > 0 ? "up" : change < 0 ? "down" : "";

    const reasons = new Map();
    let earned = 0;
    for (let i = 0; i < real.length; i++) {
        const prev = i === 0 ? opening : real[i - 1].y;
        const d = real[i].y - prev;
        if (d <= 0) continue;
        earned += d;
        const r = real[i].z || "Other";
        reasons.set(r, (reasons.get(r) || 0) + d);
    }
    $("stat-earned").textContent = real.length ? "+" + fmt.format(earned) : "–";
    $("stat-last").textContent = ago(info?.last_activity);
    $("subtitle").textContent = real.length
        ? `${real.length} data points · ${(data.annotations || []).length} events`
        : "No activity in this range";
    renderReasons(reasons, earned);
}

function renderReasons(reasons, earned) {
    const ul = $("reasons");
    ul.replaceChildren();
    if (!earned) {
        const li = document.createElement("li");
        li.className = "none";
        li.textContent = "Nothing earned in this range.";
        ul.append(li);
        return;
    }
    for (const [reason, amount] of [...reasons].sort((a, b) => b[1] - a[1])) {
        const li = document.createElement("li");
        const name = document.createElement("span");
        name.textContent = reason;
        const value = document.createElement("span");
        value.className = "amount";
        value.textContent = `+${fmt.format(amount)} · ${Math.round((100 * amount) / earned)}%`;
        const bar = document.createElement("div");
        bar.className = "bar";
        const fill = document.createElement("span");
        fill.style.width = `${(100 * amount) / earned}%`;
        bar.append(fill);
        li.append(name, value, bar);
        ul.append(li);
    }
}

// ---------- log ----------

const log = { open: false, paused: false, offset: 0, timer: null, partial: "", seq: 0, MAX_LINES: 1500 };

function lineClass(line) {
    if (/\bERROR\b/.test(line)) return "error";
    if (/\bWARN\b/.test(line)) return "warn";
    if (/ \+\d+ → /.test(line)) return "gain";
    return "";
}

async function pollLog() {
    clearTimeout(log.timer);
    const seq = ++log.seq; // a poll still in flight from before a pause/hide gets dropped
    if (!log.open || log.paused) return;
    try {
        const res = await fetch(`log?lastIndex=${log.offset}`);
        const text = await res.text();
        if (seq !== log.seq) return;
        if (res.ok) {
            log.offset = parseInt(res.headers.get("X-Log-Offset")) || 0;
            appendLog(text);
        } else if (!$("log").childElementCount) {
            appendLog("No log file yet. Set save = true under [logger] to write one.\n");
        }
    } catch { /* retry on the next tick */ }
    if (seq === log.seq) log.timer = setTimeout(pollLog, 2000);
}

function appendLog(text) {
    if (!text) return;
    const box = $("log");
    const frag = document.createDocumentFragment();
    // a response can end mid-line: keep the fragment for the next one
    const lines = (log.partial + text).split("\n");
    log.partial = lines.pop();
    for (const line of lines) {
        if (!line) continue;
        const div = document.createElement("div");
        div.textContent = line;
        div.className = lineClass(line);
        frag.append(div);
    }
    box.append(frag);
    while (box.childElementCount > log.MAX_LINES) box.firstElementChild.remove();
    if ($("log-follow").checked) box.scrollTop = box.scrollHeight;
}

function setLogOpen(open) {
    log.open = open;
    store.set("logOpen", String(open));
    $("log").hidden = !open;
    $("log-pause").hidden = !open;
    $("log-toggle").textContent = open ? "Hide" : "Show";
    $("log-toggle").setAttribute("aria-expanded", String(open));
    if (open) pollLog();
}

function setLogPaused(paused) {
    log.paused = paused;
    const b = $("log-pause");
    const label = paused ? "Resume log updates" : "Pause log updates";
    b.title = label;
    b.setAttribute("aria-label", label);
    b.querySelector("svg").innerHTML = paused ? '<path d="M7 5l12 7-12 7z"/>' : '<path d="M9 5v14M15 5v14"/>';
    if (!paused) pollLog();
}

// ---------- wiring ----------

function setTheme(theme) {
    document.documentElement.dataset.theme = theme;
    store.set("theme", theme);
    themeChart();
}

$("theme").addEventListener("click", () =>
    setTheme(document.documentElement.dataset.theme === "dark" ? "light" : "dark"));
$("menu").addEventListener("click", () => $("sidebar").classList.toggle("open"));
$("filter").addEventListener("input", renderList);
$("sort").value = state.sort;
$("sort").addEventListener("change", (e) => {
    state.sort = e.target.value;
    store.set("sort", state.sort);
    renderList();
});
$("presets").addEventListener("click", (e) => {
    if (e.target.dataset.days != null) applyPreset(parseInt(e.target.dataset.days));
});
for (const id of ["start", "end"]) {
    $(id).addEventListener("change", () => {
        state.days = -1; // custom range
        markPreset();
        loadData();
    });
}
$("annotations").setAttribute("aria-pressed", String(state.annotations));
$("annotations").addEventListener("click", (e) => {
    state.annotations = !state.annotations;
    store.set("annotations", String(state.annotations));
    e.currentTarget.setAttribute("aria-pressed", String(state.annotations));
    drawAnnotations();
});
$("log-toggle").addEventListener("click", () => setLogOpen(!log.open));
$("log-pause").addEventListener("click", () => setLogPaused(!log.paused));

chart.render().then(themeChart);
$("end").value = isoDate(new Date());
$("start").value = state.days > 0 ? isoDate(new Date(Date.now() - state.days * DAY)) : "";
markPreset();
loadStreamers().then(() => state.loaded || loadData());
setInterval(loadStreamers, REFRESH_MS);
setLogOpen(store.get("logOpen", "false") === "true");
