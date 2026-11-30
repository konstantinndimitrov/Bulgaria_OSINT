const css = (v) => getComputedStyle(document.documentElement).getPropertyValue(v).trim();
const $ = (s, root = document) => root.querySelector(s);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const KIND = { company: "фирма", person: "лице", offshore: "офшор", party: "партия" };

function style() {
  const g = { own: css("--own"), mgmt: css("--mgmt"), contract: css("--contract"), match: css("--match"), debt: css("--debt"), donation: css("--donation"), family: css("--family") };
  return [
    { selector: "node", style: {
      label: "data(label)", color: css("--text"), "font-size": 11, "font-family": "IBM Plex Sans, sans-serif",
      "text-valign": "bottom", "text-margin-y": 5, "text-wrap": "ellipsis", "text-max-width": 160, "min-zoomed-font-size": 7,
      "text-outline-color": css("--bg"), "text-outline-width": 2, width: 20, height: 20, "background-color": css("--person") } },
    { selector: "node[kind = 'company']", style: { shape: "round-rectangle", "background-color": css("--company"), width: 24, height: 18 } },
    { selector: "node[kind = 'offshore']", style: { shape: "diamond", "background-color": css("--offshore"), width: 24, height: 24 } },
    { selector: "node[kind = 'party']", style: { shape: "hexagon", "background-color": css("--party"), width: 28, height: 28 } },
    { selector: "node[tags *= 'ПЕП']", style: { "background-color": css("--pep"), shape: "star", width: 28, height: 28 } },
    { selector: "node[score >= 4]", style: { "border-width": 3, "border-color": css("--danger") } },
    { selector: "node[?hl]", style: { "border-width": 4, "border-color": css("--accent"), width: 32, height: 32, "font-weight": 600, "font-size": 13 } },
    { selector: "node:selected", style: { "overlay-color": css("--accent"), "overlay-opacity": 0.25, "overlay-padding": 6 } },
    { selector: "edge", style: {
      width: 1.6, "curve-style": "bezier", "target-arrow-shape": "triangle", "arrow-scale": 0.8,
      label: "data(label)", "font-size": 9, color: css("--muted"), "text-rotation": "autorotate", "min-zoomed-font-size": 9,
      "text-outline-color": css("--bg"), "text-outline-width": 2, "line-color": g.mgmt, "target-arrow-color": g.mgmt } },
    ...Object.entries(g).map(([k, c]) => ({ selector: `edge[group = '${k}']`, style: { "line-color": c, "target-arrow-color": c } })),
    { selector: "edge[group = 'match']", style: { "line-style": "dotted", width: 2.5, "target-arrow-shape": "none" } },
    { selector: "edge[group = 'family']", style: { "line-style": "dashed", width: 2 } },
    { selector: "edge[confidence < 60]", style: { opacity: 0.55 } },
    { selector: "edge[until]", style: { "line-style": "dashed", opacity: 0.45 } },
    { selector: ".faded", style: { opacity: 0.12 } },
  ];
}

const BIG = 300;  // над толкова обекта: бърза подредба и рисуване без надписи по връзките
const FCOSE = typeof cytoscapeFcose !== "undefined" && (cytoscape.use(cytoscapeFcose), true);

function layout(cy, fit = true) {
  const n = cy.nodes().length, hl = cy.nodes("[?hl]");
  if (hl.length === 1 && n > 14 && n <= BIG) {  // един център: концентрични кръгове по разстояние от него
    const d = cy.elements().dijkstra(hl[0]);
    cy.layout({ name: "concentric", fit, padding: 30, minNodeSpacing: 26, avoidOverlap: true, levelWidth: () => 1,
      concentric: (node) => 10 - Math.min(d.distanceTo(node), 9) }).run();
    return;
  }
  if (n <= 14) {
    cy.layout({ name: "breadthfirst", roots: hl.length ? "node[?hl]" : undefined, spacingFactor: 1.35, padding: 40, fit }).run();
    return;
  }
  // fcose: спектрална начална подредба, десетки пъти по-бърза от cose при хиляди обекти
  cy.layout(FCOSE
    ? { name: "fcose", quality: n > BIG ? "draft" : "default", animate: false, fit, padding: 30, randomize: true,
        nodeRepulsion: () => 9000, idealEdgeLength: () => 90, nodeSeparation: 60, packComponents: true }
    : { name: "cose", animate: false, fit, padding: 30, nodeRepulsion: () => 9000, idealEdgeLength: () => 90,
        gravity: 0.3, numIter: n > BIG ? 200 : 1500, nodeOverlap: 12, randomize: true }).run();
}

function draw(container, elements) {
  const big = elements.filter((el) => !el.data.source).length > BIG;
  const st = style();
  // голям граф: прави връзки без надписи (надписът е при клик) и без прерисуване на връзките при местене
  if (big) st.push({ selector: "edge", style: { "curve-style": "haystack", label: "", "target-arrow-shape": "none", width: 1 } });
  st.push({ selector: "node[more > 0]", style: { "border-width": 2, "border-style": "dashed", "border-color": css("--accent") } });
  const cy = cytoscape({ container, elements, style: st, minZoom: 0.02, maxZoom: 2.5, wheelSensitivity: 0.25,
    hideEdgesOnViewport: big, textureOnViewport: big, pixelRatio: big ? 1 : "auto" });
  layout(cy);
  if (cy.zoom() > 1.6) { cy.zoom(1.6); cy.center(); }
  const info = $("#node-info");
  cy.on("tap", "node", (e) => showNode(cy, e.target, info));
  cy.on("tap", "edge", (e) => showEdge(e.target, info));
  cy.on("tap", (e) => { if (e.target === cy && info) { info.hidden = true; cy.elements().removeClass("faded"); } });
  cy.on("dbltap", "node", (e) => { location.href = "/e/" + encodeURIComponent(e.target.id()); });
  return cy;
}

async function showNode(cy, node, info) {
  cy.elements().addClass("faded");
  node.closedNeighborhood().removeClass("faded");
  if (!info) { location.href = "/e/" + encodeURIComponent(node.id()); return; }
  info.hidden = false;
  info.innerHTML = `<p class="muted small">зарежда…</p>`;
  const r = await fetch("/api/entity/" + encodeURIComponent(node.id()));
  if (!r.ok) { info.textContent = "Грешка при зареждане."; return; }
  const e = await r.json();
  const flags = e.flags.map((f) => `<li><span class="chip f-${esc(f.code)}">⚑ ${esc(f.detail)}</span></li>`).join("");
  info.innerHTML = `
    <button class="close link" aria-label="Затвори">✕</button>
    <p><span class="tag ${esc(e.kind)}">${KIND[e.kind] || esc(e.kind)}</span> ${e.id.startsWith("c:") ? `<span class="mono muted">ЕИК ${esc(e.id.slice(2))}</span>` : ""}</p>
    <h3>${esc(e.name)}</h3>
    ${e.tags ? `<p class="small">${esc(e.tags)}</p>` : ""}
    ${e.address ? `<p class="small muted">${esc(e.address)}</p>` : ""}
    <p class="small">${e.links} връзки в базата${e.score ? ` · риск ⚑ ${e.score}` : ""}</p>
    ${flags ? `<ul class="plain">${flags}</ul>` : ""}
    <div class="row"><a class="btn" href="/e/${encodeURIComponent(e.id)}">Отвори профила</a>
      <button class="ghost" data-expand>＋ Разгъни</button></div>`;
  $(".close", info).onclick = () => { info.hidden = true; cy.elements().removeClass("faded"); };
  $("[data-expand]", info).onclick = () => expand(cy, node.id());
}

function showEdge(edge, info) {
  if (!info) return;
  const d = edge.data();
  info.hidden = false;
  info.innerHTML = `<button class="close link" aria-label="Затвори">✕</button>
    <h3>${esc(d.label)}</h3>
    <p class="small">${esc(edge.source().data("label"))} → ${esc(edge.target().data("label"))}</p>
    <p class="mono small">${esc(d.since || "?")} – ${esc(d.until || "действаща")}</p>
    ${d.note ? `<p class="small">${esc(d.note)}</p>` : ""}
    <p class="mono muted small">${esc(d.doc)}</p>`;
  $(".close", info).onclick = () => { info.hidden = true; };
}

const state = { cy: null, params: () => new URLSearchParams() };

async function expand(cy, id) {
  const p = state.params();
  p.set("depth", "1");
  const r = await fetch(`/api/graph/${encodeURIComponent(id)}?${p}`);
  if (!r.ok) return;
  const { elements } = await r.json();
  const fresh = elements.filter((el) => !cy.getElementById(el.data.id).length);
  fresh.forEach((el) => { if (!el.data.source) el.data.hl = false; });
  const origin = cy.getElementById(id).position();
  cy.add(fresh.filter((el) => !el.data.source).map((el) => ({ ...el, position: { x: origin.x + Math.random() * 80 - 40, y: origin.y + Math.random() * 80 - 40 } })));
  cy.add(fresh.filter((el) => el.data.source));
  cy.layout(FCOSE ? { name: "fcose", quality: "default", animate: false, randomize: false, fit: true, padding: 30, nodeRepulsion: () => 9000, idealEdgeLength: () => 90 }
    : { name: "cose", animate: false, randomize: false, fit: true, padding: 30, nodeRepulsion: () => 9000, idealEdgeLength: () => 90 }).run();
}

// ---------- профил: граф с контроли ----------
function monthToDate(v) { const y = Math.floor(v / 12), m = (v % 12) + 1; return `${y}-${String(m).padStart(2, "0")}-01`; }

function profileGraph(box) {
  const slider = $("#g-date"), out = $("#g-date-out"), all = $("#g-all"), depth = $("#g-depth");
  const now = new Date(), minYear = +slider.dataset.minYear || 2021;
  slider.min = minYear * 12; slider.max = now.getFullYear() * 12 + now.getMonth(); slider.value = slider.max;
  const groups = () => [...document.querySelectorAll(".groups input:checked")].map((i) => i.value).join(",");
  state.params = () => new URLSearchParams({ depth: depth ? depth.value : "1", groups: groups(), date: all.checked ? "" : monthToDate(+slider.value) });
  const load = async () => {
    out.textContent = all.checked ? "цялата история" : monthToDate(+slider.value);
    const r = await fetch(`/api/graph/${encodeURIComponent(box.dataset.id)}?${state.params()}`);
    if (!r.ok) { box.textContent = "Грешка при зареждане на графа."; return; }
    const data = await r.json();
    if (state.cy) state.cy.destroy();
    state.cy = draw(box, data.elements);
    $(".graph-note")?.remove();
    if (data.truncated) box.insertAdjacentHTML("afterend", `<p class="graph-note note">Графът е съкратен: обекти с над 40 връзки (възложители, банки, агенти) не са разгърнати, а общият брой е до 350. Използвайте „＋ Разгъни“ върху конкретен възел.</p>`);
  };
  let t;
  slider.addEventListener("input", () => { out.textContent = monthToDate(+slider.value); clearTimeout(t); t = setTimeout(load, 250); });
  all.addEventListener("change", () => { slider.disabled = all.checked; load(); });
  depth?.addEventListener("change", load);
  document.querySelectorAll(".groups input").forEach((i) => i.addEventListener("change", load));
  load();
}

function wireTools() {
  $("#g-fit")?.addEventListener("click", () => state.cy?.fit(undefined, 30));
  $("#g-png")?.addEventListener("click", () => {
    if (!state.cy) return;
    const a = document.createElement("a");
    a.href = state.cy.png({ full: true, scale: 2, bg: css("--bg") });
    a.download = "graph.png";
    a.click();
  });
}

// ---------- голям граф на нива ----------
// Ядро = 10-те най-свързани обекта; ниво N = на N стъпки от ядрото. Показват се толкова нива, колкото се събират
// в BIG обекта, а останалите се добавят с бутон. Нищо не се маха: „Всички“ показва целия граф.
function levelsOf(elements) {
  const adj = new Map(elements.filter((e) => !e.data.source).map((n) => [n.data.id, []]));
  elements.forEach((e) => { if (e.data.source && adj.has(e.data.source) && adj.has(e.data.target)) {
    adj.get(e.data.source).push(e.data.target); adj.get(e.data.target).push(e.data.source); } });
  const core = [...adj.keys()].sort((a, b) => adj.get(b).length - adj.get(a).length).slice(0, 10);
  const lvl = new Map(core.map((id) => [id, 0]));
  for (let front = core; front.length;) {
    const next = [];
    front.forEach((id) => adj.get(id).forEach((n) => { if (!lvl.has(n)) { lvl.set(n, lvl.get(id) + 1); next.push(n); } }));
    front = next;
  }
  const last = Math.max(0, ...lvl.values()) + 1;
  adj.forEach((_, id) => { if (!lvl.has(id)) lvl.set(id, last); });  // несвързани с ядрото – последно ниво
  return { lvl, adj, last };
}

function drawLevels(box, elements) {
  const { lvl, adj, last } = levelsOf(elements);
  const upTo = (L) => [...lvl.values()].filter((v) => v <= L).length;
  let start = 0;
  while (start < last && upTo(start + 1) <= 500) start++;  // начален изглед до ~500 обекта
  const bar = document.createElement("div");
  bar.className = "ctl graph-levels";
  (box.closest(".graph-wrap") || box).before(bar);
  const show = (L) => {
    const keep = (id) => lvl.get(id) <= L;
    const els = elements.filter((e) => (e.data.source ? keep(e.data.source) && keep(e.data.target) : keep(e.data.id)))
      .map((e) => (e.data.source ? e : { ...e, data: { ...e.data, more: adj.get(e.data.id).filter((n) => !keep(n)).length } }));
    if (state.cy) state.cy.destroy();
    state.cy = draw(box, els);
    bar.innerHTML = `<span>Ниво:</span>` + Array.from({ length: last + 1 }, (_, i) => i)
      .filter((i) => i === last || upTo(i) < upTo(i + 1))
      .map((i) => `<button class="${i === L ? "" : "ghost"}" data-l="${i}">${i === last ? "всички" : i + 1} <small>${upTo(i)}</small></button>`).join("")
      + `<span class="muted small">Пунктирна рамка = има още връзки на следващото ниво.</span>`;
    bar.querySelectorAll("button").forEach((b) => (b.onclick = () => show(+b.dataset.l)));
  };
  show(start);
}

// ---------- инициализация ----------
const box = $("#graph"), data = $("#graph-data");
if (box && data) addEventListener("load", () => {
  const els = JSON.parse(data.textContent);
  if (els.filter((e) => !e.data.source).length > BIG) drawLevels(box, els);
  else state.cy = draw(box, els);
});
else if (box && box.dataset.id) profileGraph(box);
wireTools();

// табове в профила
document.querySelectorAll(".tabs a").forEach((a) => a.addEventListener("click", (e) => {
  e.preventDefault();
  document.querySelectorAll(".tabs a, .tab").forEach((x) => x.classList.remove("on"));
  a.classList.add("on");
  $(a.getAttribute("href")).classList.add("on");
  if (a.getAttribute("href") === "#graph-tab") state.cy?.resize();
  const sec = $(a.getAttribute("href"));
  if (sec.dataset.src && !sec.dataset.loaded) { sec.dataset.loaded = 1; loadInto(sec, sec.dataset.src); }
}));

// табове, които се зареждат при отваряне, със страници вътре
async function loadInto(sec, url) {
  const body = $(".life-body", sec) || sec;
  body.style.opacity = 0.5;
  const r = await fetch(url);
  body.innerHTML = r.ok ? await r.text() : `<p class="muted">Грешка при зареждане.</p>`;
  body.style.opacity = 1;
  body.querySelectorAll(".pager a").forEach((p) => (p.onclick = (e) => { e.preventDefault(); loadInto(sec, p.href); sec.scrollIntoView(); }));
}

// път: чекбоксовете за видове връзки пълнят скритото поле
const grpField = $("input[name=groups]");
if (grpField) document.querySelectorAll(".grp").forEach((c) => c.addEventListener("change", () => {
  grpField.value = [...document.querySelectorAll(".grp:checked")].map((x) => x.value).join(",");
}));

// подсказки при писане на име
const hits = $("#hits");
if (hits) {
  let timer;
  document.querySelectorAll("input[list=hits]").forEach((inp) => inp.addEventListener("input", () => {
    clearTimeout(timer);
    if (inp.value.length < 3 || inp.value.includes(":")) return;
    timer = setTimeout(async () => {
      const res = await fetch("/api/search?q=" + encodeURIComponent(inp.value));
      hits.replaceChildren(...(await res.json()).map((r) => {
        const o = document.createElement("option");
        o.value = r.id;
        o.label = `${r.name} (${KIND[r.kind] || r.kind})${r.score ? " ⚑" + r.score : ""}`;
        return o;
      }));
    }, 250);
  }));
}
