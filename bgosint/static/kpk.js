// „Орбита“ на дяловете от декларациите пред КПК: лицето в центъра, фирмите в орбита, времето е релса с гара за всяка година.
// Между годините всичко се преплита плавно: дял, който изчезва, гасне; новият се запалва; прехвърленият изстрелва лъч към новия собственик.
(() => {
  const box = document.getElementById("kpk-orbit");
  if (!box) return;
  const D = JSON.parse(document.getElementById("kpk-data").textContent);
  const years = Object.keys(D.years).sort(), n = years.length;
  const svg = box.querySelector("svg"), stats = box.querySelector(".orbit-stats");
  const rail = box.querySelector(".rail"), track = box.querySelector(".rail-track"), fill = box.querySelector(".rail-fill");
  const handle = box.querySelector(".rail-handle"), play = box.querySelector(".rail-play");
  // страница на фирма (ТР): по-широко платно, собствениците на вътрешния пръстен, управата на външния, дневник отстрани
  const TR = D.by === "holder", log = box.querySelector(".orbit-log");
  const [W, H, CX, CY, R1, R2] = TR ? [1200, 640, 600, 320, 150, 265] : [800, 456, 400, 228, 140, 200];
  const NS = "http://www.w3.org/2000/svg", CIRC = 2 * Math.PI * R1;
  svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const el = (tag, attrs, parent = svg) => {
    const x = document.createElementNS(NS, tag);
    for (const k in attrs) x.setAttribute(k, attrs[k]);
    parent.appendChild(x);
    return x;
  };
  const cut = (s, k) => (s.length > k ? s.slice(0, k - 1) + "…" : s);
  const clamp = (v) => Math.max(0, Math.min(1, v));

  // фирмите: всички години заедно, всяка на свой постоянен ъгъл
  // на страницата на лицето възлите са фирмите му, на страницата на фирмата – декларантите на дял в нея
  const key = (ch) => (D.by === "holder" ? [ch.holder_id, ch.holder] : [ch.company_id, ch.company]);
  const comps = new Map();
  years.forEach((y, i) => D.years[y].forEach((h) => {
    const c = comps.get(h.id) || { id: h.id, name: h.name, group: h.group || "", held: new Array(n).fill(0) };
    c.held[i] = 1;
    if (h.group === "own") c.group = "own";
    comps.set(h.id, c);
  }));
  D.changes.forEach((ch) => {
    const [id, name] = key(ch);
    if (!comps.has(id)) comps.set(id, { id, name, held: new Array(n).fill(0) });
  });
  const list = [...comps.values()];
  const ring = (c) => (TR && c.group !== "own" ? R2 : R1);
  for (const r of [R1, R2]) {
    const on = list.filter((c) => ring(c) === r);  // половин стъпка отместване: горе остава място за надписа на пръстена
    on.forEach((c, i) => { c.r = r; c.a = -Math.PI / 2 + (2 * Math.PI * (i + 0.5)) / on.length; });
  }
  const at = (a, r) => [CX + r * Math.cos(a), CY + r * Math.sin(a)];

  const defs = el("defs", {});
  const glow = el("filter", { id: "kpk-glow", x: "-50%", y: "-50%", width: "200%", height: "200%" }, defs);
  el("feGaussianBlur", { stdDeviation: "3.5", result: "b" }, glow);
  const merge = el("feMerge", {}, glow);
  el("feMergeNode", { in: "b" }, merge);
  el("feMergeNode", { in: "SourceGraphic" }, merge);
  for (const r of [R1, R2]) el("circle", { cx: CX, cy: CY, r, class: "orbit-ring" });
  const sweep = el("circle", { cx: CX, cy: CY, r: R1, class: "orbit-sweep", transform: `rotate(-90 ${CX} ${CY})` });
  sweep.style.strokeDasharray = CIRC;
  if (TR) {
    el("text", { x: CX, y: CY - R1 - 8, "text-anchor": "middle", class: "orbit-ring-label own" }).textContent = "СОБСТВЕНОСТ";
    el("text", { x: CX, y: CY - R2 - 8, "text-anchor": "middle", class: "orbit-ring-label mgmt" }).textContent = "УПРАВА";
  }

  list.forEach((c) => {
    const [x, y] = at(c.a, c.r), right = Math.cos(c.a) >= 0;
    c.spoke = el("line", { x1: CX, y1: CY, x2: x, y2: y, class: "orbit-spoke" });
    const g = el("a", { href: "/e/" + encodeURIComponent(c.id), class: "orbit-node " + D.by + " " + (c.group || "") });
    c.dot = el("circle", { cx: x, cy: y, r: 7, filter: "url(#kpk-glow)" }, g);
    c.label = el("text", { x: x + (right ? 12 : -12), y: y + 4, "text-anchor": right ? "start" : "end" }, g);
    c.label.textContent = cut(c.name, TR ? 30 : 26);
    el("title", {}, g).textContent = c.name;
    c.mark = el("text", { x, y: y - 12, "text-anchor": "middle", class: "orbit-mark" });
  });

  // промените: знак при фирмата и лъч към сегашния собственик (жълт, ако е със същата фамилия: ≈ само по име)
  const fx = D.changes.map((ch) => {
    const c = comps.get(key(ch)[0]), j = years.indexOf(ch.year);
    const beams = (ch.owners || []).slice(0, 2).map((o, k) => {
      const a = c.a + (k ? 0.12 : -0.06), [x1, y1] = at(c.a, R1), [x2, y2] = at(a, R2), rel = o.relative;
      const line = el("line", { x1, y1, x2, y2, class: "orbit-beam" + (rel ? " rel" : "") });
      const g = el("a", { href: "/e/" + encodeURIComponent(o.id), class: "orbit-owner" + (rel ? " rel" : "") });
      el("circle", { cx: x2, cy: y2, r: 4.5, filter: "url(#kpk-glow)" }, g);
      const right = Math.cos(a) >= 0;
      el("text", { x: x2 + (right ? 9 : -9), y: y2 + 4, "text-anchor": right ? "start" : "end" }, g).textContent =
        (rel ? "≈ " : "") + cut(o.name, 24);
      el("title", {}, g).textContent = o.name;
      return { line, g };
    });
    return { ch, c, j, beams };
  });

  const core = el("g", { class: "orbit-core" });
  if (TR) el("rect", { x: CX - 24, y: CY - 24, width: 48, height: 48, rx: 4, transform: `rotate(45 ${CX} ${CY})`, filter: "url(#kpk-glow)" }, core);
  else el("circle", { cx: CX, cy: CY, r: 22, filter: "url(#kpk-glow)" }, core);
  const coreName = el("text", { x: CX, y: CY + (TR ? 56 : 42), "text-anchor": "middle" }, core);
  coreName.textContent = cut(D.name, 34);
  el("title", {}, coreName).textContent = D.name;
  const yearText = el("text", { x: CX, y: CY + 6, "text-anchor": "middle", class: "orbit-year" }, core);

  const SIGN = { "нов дял": "+", "дялът изчезва": "−", "прехвърлен дял": "⇢", "влиза": "+", "излиза": "−" };
  const MARK = { "+": "up", "−": "down", "⇢": "moved" };
  let t = n - 1;

  function draw() {
    const i = Math.floor(t), f = t - i, near = Math.round(t);
    list.forEach((c) => {
      const p = n > 1 && i < n - 1 ? c.held[i] * (1 - f) + c.held[i + 1] * f : c.held[Math.min(i, n - 1)];
      c.dot.setAttribute("r", 3 + 5 * p);
      c.dot.style.opacity = 0.18 + 0.82 * p;
      c.label.style.opacity = 0.3 + 0.7 * p;
      c.spoke.style.opacity = 0.08 + 0.5 * p;
      c.mark.textContent = "";
    });
    fx.forEach(({ ch, c, j, beams }) => {
      const k = n > 1 ? clamp(t - (j - 1)) : 1;  // 0 преди годината на промяната, 1 в нея
      beams.forEach(({ line, g }) => {
        line.style.opacity = k;
        line.style.strokeDashoffset = 200 * (1 - k);
        g.style.opacity = k;
      });
      if (k > 0.05) {
        c.mark.textContent = SIGN[ch.kind] || "";
        c.mark.setAttribute("class", "orbit-mark " + MARK[SIGN[ch.kind]]);
        c.mark.style.opacity = k;
      }
    });
    const y = years[near], here = D.changes.filter((ch) => ch.year === y);
    const cnt = (sign) => here.filter((ch) => SIGN[ch.kind] === sign).length;
    yearText.textContent = y;
    sweep.style.strokeDashoffset = CIRC * (1 - (n > 1 ? t / (n - 1) : 1));
    if (log) {
      log.innerHTML = `<h3>${y}</h3>` + (here.length ? "" : '<p class="muted">Без промени спрямо предходната година.</p>');
      here.forEach((ch) => {
        const c = comps.get(key(ch)[0]), a = document.createElement("a");
        a.href = "/e/" + encodeURIComponent(c.id);
        a.className = "log-row " + MARK[SIGN[ch.kind]];
        a.innerHTML = `<b>${SIGN[ch.kind]}</b><span></span><small>${c.group === "own" ? "собственик" : "управа"}</small>`;
        a.querySelector("span").textContent = c.name;
        log.appendChild(a);
      });
    }
    stats.textContent = (D.by === "company"
      ? `${y}: ${D.years[y].length} дяла · + ${cnt("+")} нови · − ${cnt("−")} изчезнали · ⇢ ${cnt("⇢")} прехвърлени`
      : `${y}: ${D.years[y].length} лица в ТР · + ${cnt("+")} влизат · − ${cnt("−")} излизат`)
      + (here.some((ch) => ch.relative && ch.relative.length) ? " · ≈ към човек със същата фамилия" : "");
    const pct = n > 1 ? (100 * t) / (n - 1) : 100;
    handle.style.left = fill.style.width = pct + "%";
    rail.setAttribute("aria-valuenow", y);
    rail.setAttribute("aria-valuetext", stats.textContent);
  }

  // релсата: гара за всяка година, дръжката се влачи плавно и при пускане се закача за най-близката година
  rail.setAttribute("aria-valuemin", years[0]);
  rail.setAttribute("aria-valuemax", years[n - 1]);
  years.forEach((y, i) => {
    const s = document.createElement("button");
    s.type = "button";
    s.className = "rail-stop";
    s.style.left = (n > 1 ? (100 * i) / (n - 1) : 100) + "%";
    s.innerHTML = `<i></i><span>${y}</span>`;
    s.tabIndex = -1;
    s.onclick = () => glide(i);
    track.appendChild(s);
  });
  let anim = null;
  function glide(to) {
    cancelAnimationFrame(anim);
    if (still) { t = to; return draw(); }
    const from = t, t0 = performance.now(), dur = 450 + 350 * Math.abs(to - from);
    const step = (now) => {
      const q = clamp((now - t0) / dur), e = q < 0.5 ? 4 * q * q * q : 1 - Math.pow(-2 * q + 2, 3) / 2;
      t = from + (to - from) * e;
      draw();
      if (q < 1) anim = requestAnimationFrame(step);
    };
    anim = requestAnimationFrame(step);
  }
  const fromX = (x) => {
    const r = track.getBoundingClientRect();
    return clamp((x - r.left) / r.width) * (n - 1);
  };
  track.addEventListener("pointerdown", (ev) => {
    if (n < 2 || ev.target.closest(".rail-stop")) return;
    cancelAnimationFrame(anim);
    track.setPointerCapture(ev.pointerId);
    rail.classList.add("drag");
    t = fromX(ev.clientX);
    draw();
  });
  track.addEventListener("pointermove", (ev) => {
    if (!track.hasPointerCapture(ev.pointerId)) return;
    t = fromX(ev.clientX);
    draw();
  });
  track.addEventListener("pointerup", () => { rail.classList.remove("drag"); glide(Math.round(t)); });
  rail.addEventListener("keydown", (ev) => {
    const k = { ArrowLeft: -1, ArrowDown: -1, ArrowRight: 1, ArrowUp: 1 }[ev.key];
    if (k) glide(Math.max(0, Math.min(n - 1, Math.round(t) + k)));
    else if (ev.key === "Home") glide(0);
    else if (ev.key === "End") glide(n - 1);
    else return;
    ev.preventDefault();
  });
  play.onclick = () => {
    if (n < 2) return;
    t = 0;
    draw();
    let i = 0;
    const next = () => { if (++i < n) { glide(i); setTimeout(next, 1400); } };
    setTimeout(next, 300);
  };
  if (n < 2) rail.classList.add("single");
  draw();
})();
