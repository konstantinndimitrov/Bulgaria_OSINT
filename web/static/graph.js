const css = (v) => getComputedStyle(document.documentElement).getPropertyValue(v).trim();
const $ = (s, root = document) => root.querySelector(s);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const KIND = { company: "фирма", person: "лице", offshore: "офшор", party: "партия" };

function style() {
  const g = { own: css("--own"), mgmt: css("--mgmt"), contract: css("--contract"), match: css("--match"), debt: css("--debt"), donation: css("--donation"), family: css("--family") };
  const bg = css("--bg"), panel = css("--panel");
  return [
    { selector: "node", style: {
      label: "data(label)", color: css("--text"), "font-size": 11, "font-family": "IBM Plex Sans, sans-serif",
      "text-valign": "bottom", "text-halign": "center", "text-margin-y": 6, "text-wrap": "wrap", "text-max-width": 150,
      "min-zoomed-font-size": 8, "text-background-color": bg, "text-background-opacity": 0.78, "text-background-padding": 2,
      "text-background-shape": "roundrectangle",
      width: "data(size)", height: "data(size)", "background-color": css("--person"),
      "border-width": 2, "border-color": panel, "transition-property": "opacity, border-width", "transition-duration": "150ms" } },
    { selector: "node[kind = 'company']", style: { shape: "round-rectangle", "background-color": css("--company"), height: "mapData(size, 16, 48, 13, 34)" } },
    { selector: "node[kind = 'offshore']", style: { shape: "diamond", "background-color": css("--offshore") } },
    { selector: "node[kind = 'party']", style: { shape: "hexagon", "background-color": css("--party") } },
    { selector: "node[tags *= 'ПЕП']", style: { "background-color": css("--pep"), shape: "star" } },
    { selector: "node[score >= 4]", style: { "border-width": 3, "border-color": css("--danger") } },
    { selector: "node[?hl]", style: { "border-width": 4, "border-color": css("--accent"), "font-weight": 600, "font-size": 13,
      "underlay-color": css("--accent"), "underlay-opacity": 0.18, "underlay-padding": 8, "underlay-shape": "ellipse", "z-index": 10 } },
    { selector: "node:selected", style: { "overlay-color": css("--accent"), "overlay-opacity": 0.22, "overlay-padding": 6 } },
    { selector: "edge", style: {
      width: "mapData(n, 1, 4, 1.4, 3.2)", "curve-style": "bezier", "control-point-step-size": 30,
      "target-arrow-shape": "triangle", "arrow-scale": 0.7, opacity: 0.7, label: "",
      "font-size": 9, color: css("--text"), "text-rotation": "autorotate", "text-background-color": bg,
      "text-background-opacity": 0.85, "text-background-padding": 2, "text-background-shape": "roundrectangle",
      "line-color": g.mgmt, "target-arrow-color": g.mgmt } },
    ...Object.entries(g).map(([k, c]) => ({ selector: `edge[group = '${k}']`, style: { "line-color": c, "target-arrow-color": c } })),
    { selector: "edge[group = 'match']", style: { "line-style": "dotted", width: 2.2, "target-arrow-shape": "none" } },
    { selector: "edge[group = 'family']", style: { "line-style": "dashed", width: 1.8, "target-arrow-shape": "none" } },
    // ≈ връзките са по име: по-тънки и по-бледи, колкото по-несигурни са
    { selector: "edge[cert = 'high'], edge[cert = 'mid'], edge[cert = 'low']", style: { width: 1.3, opacity: 0.6 } },
    { selector: "edge[confidence < 60]", style: { width: 1, opacity: 0.4 } },
    { selector: "edge[until]", style: { "line-style": "dashed", opacity: 0.35 } },
    // надписът на връзката – само при посочване или избор: иначе графът е нечетим
    { selector: "edge.show, edge:selected", style: { label: "data(label)", opacity: 1, "z-index": 20 } },
    { selector: ".faded", style: { opacity: 0.1, "text-opacity": 0 } },
  ];
}

const BIG = 300;  // над толкова обекта: бърза подредба и рисуване без надписи по връзките
const FCOSE = typeof cytoscapeFcose !== "undefined" && (cytoscape.use(cytoscapeFcose), true);

// няколко роли между едни и същи двама (управител + собственик) стават една по-дебела връзка
function mergeEdges(elements) {
  const nodes = elements.filter((e) => !e.data.source), merged = new Map(), deg = new Map();
  for (const e of elements.filter((x) => x.data.source)) {
    const key = e.data.source + ">" + e.data.target, m = merged.get(key);
    if (!m) { merged.set(key, { ...e, data: { ...e.data, n: 1, parts: [e.data] } }); continue; }
    m.data.parts.push(e.data);
    m.data.n += 1;
    if (!m.data.label.split(" · ").includes(e.data.label)) m.data.label += " · " + e.data.label;
    if (e.data.cert === "exact") m.data.cert = "exact";  // поне една точна връзка: стилът е на точна
    if (!e.data.until) m.data.until = null;  // поне една действаща роля: връзката е действаща
  }
  for (const e of merged.values()) for (const id of [e.data.source, e.data.target]) deg.set(id, (deg.get(id) || 0) + 1);
  // размерът расте с броя връзки: централните обекти се виждат веднага
  const sized = nodes.map((n) => ({ ...n, data: { ...n.data, size: n.data.hl ? 40 : Math.min(46, 16 + 5 * Math.sqrt(deg.get(n.data.id) || 0)) } }));
  return [...sized, ...merged.values()];
}

function layout(cy, fit = true) {
  const n = cy.nodes().length;
  if (n <= 3) { cy.layout({ name: "grid", fit, padding: 60, avoidOverlap: true }).run(); return; }
  // концентрични кръгове: центърът (или най-свързаният обект във всяка отделна група) в средата; всяка стъпка навън е
  // следващ кръг, а пренаселен кръг се разделя на няколко. В кръга обектите са подредени по вид. Без симулация: мигновено.
  const hl = cy.nodes("[?hl]");
  const roots = cy.elements().components().map((comp) => {
    const own = comp.nodes().filter((x) => hl.contains(x));
    return own.length ? own : comp.nodes().max((x) => x.degree()).ele;
  }).reduce((acc, r) => acc.union(r), cy.collection());
  const level = new Map();
  let front = roots.toArray();
  front.forEach((x) => level.set(x.id(), 0));
  while (front.length) {
    const next = [];
    front.forEach((x) => x.neighborhood("node").forEach((y) => {
      if (!level.has(y.id())) { level.set(y.id(), level.get(x.id()) + 1); next.push(y); }
    }));
    front = next;
  }
  const byLevel = new Map();
  cy.nodes().forEach((x) => {
    const l = level.get(x.id()) ?? 0;
    if (!byLevel.has(l)) byLevel.set(l, []);
    byLevel.get(l).push(x);
  });
  const ring = new Map();
  let r = 0;
  [...byLevel.keys()].sort((a, b) => a - b).forEach((l) => {
    const list = byLevel.get(l).sort((a, b) => (a.data("kind") || "").localeCompare(b.data("kind") || "") || b.degree() - a.degree());
    const cap = l === 0 ? Infinity : Math.max(28, 16 + 12 * r);  // по-външните кръгове побират повече
    list.forEach((x, i) => ring.set(x.id(), r + Math.floor(i / cap)));
    r += l === 0 ? 1 : Math.ceil(list.length / cap);
  });
  cy.layout({ name: "concentric", fit, padding: 30, animate: false, avoidOverlap: true, minNodeSpacing: 6,
    concentric: (x) => 10000 - ring.get(x.id()), levelWidth: () => 1, startAngle: -Math.PI / 2 }).run();
}

function focus(cy, node) {
  cy.elements().addClass("faded").removeClass("show");
  node.closedNeighborhood().removeClass("faded");
  node.connectedEdges().addClass("show");
}

function unfocus(cy) { cy.elements().removeClass("faded show"); }

function draw(container, elements) {
  elements = mergeEdges(elements);
  const big = elements.filter((el) => !el.data.source).length > BIG;
  const st = style();
  // голям граф: прави връзки без стрелки и без прерисуване на връзките при местене
  if (big) st.push({ selector: "edge", style: { "curve-style": "haystack", "target-arrow-shape": "none", width: 1 } });
  st.push({ selector: "node", style: { "min-zoomed-font-size": 9 } });  // надписите се показват при приближаване
  st.push({ selector: "node[?hl]", style: { "min-zoomed-font-size": 0 } });
  st.push({ selector: "node[more > 0]", style: { "border-width": 2, "border-style": "dashed", "border-color": css("--accent") } });
  const cy = cytoscape({ container, elements, style: st, minZoom: 0.02, maxZoom: 2.5, wheelSensitivity: 0.25,
    hideEdgesOnViewport: big, textureOnViewport: big, pixelRatio: big ? 1 : "auto" });
  layout(cy);
  if (cy.zoom() > 1.4) { cy.zoom(1.4); cy.center(); }
  const info = $("#node-info");
  let pinned = false;  // след клик фокусът остава, докато не се кликне на празно
  cy.on("mouseover", "node", (e) => { if (!pinned) focus(cy, e.target); });
  cy.on("mouseout", "node", () => { if (!pinned) unfocus(cy); });
  cy.on("mouseover", "edge", (e) => e.target.addClass("show"));
  cy.on("mouseout", "edge", (e) => { if (!pinned) e.target.removeClass("show"); });
  cy.on("tap", "node", (e) => { pinned = true; focus(cy, e.target); showNode(cy, e.target, info); });
  cy.on("tap", "edge", (e) => showEdge(e.target, info));
  cy.on("tap", (e) => { if (e.target === cy) { pinned = false; unfocus(cy); if (info) info.hidden = true; } });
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
  const parts = edge.data("parts") || [edge.data()];
  info.hidden = false;
  info.innerHTML = `<button class="close link" aria-label="Затвори">✕</button>
    <p class="small">${esc(edge.source().data("label"))} → ${esc(edge.target().data("label"))}</p>
    ${parts.map((d) => `<h3>${esc(d.label)}</h3>
      <p class="mono small">${esc(d.since || "?")} – ${esc(d.until || "действаща")}</p>
      ${d.cert && d.cert !== "exact" ? `<p class="small warn-t">Връзка по име – основание: ${esc(d.basis)}</p>` : ""}
      ${d.note ? `<p class="small">${esc(d.note)}</p>` : ""}
      <p class="mono muted small">${esc(d.doc)}</p>`).join("")}`;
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
  fresh.forEach((el) => { if (el.data.source) el.data.n = 1; else Object.assign(el.data, { hl: false, size: 22 }); });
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
    bar.innerHTML = `<label class="ctl">Нива <input type="range" min="0" max="${last}" value="${L}">` +
      `<output>${L === last ? "всички" : `до ${L + 1}`} · ${upTo(L)} обекта</output></label>`;
    const range = bar.querySelector("input"), out = bar.querySelector("output");
    let t;
    range.oninput = () => {
      const v = +range.value;
      out.textContent = `${v === last ? "всички" : `до ${v + 1}`} · ${upTo(v)} обекта`;
      clearTimeout(t);
      t = setTimeout(() => show(v), 200);
    };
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
