// Графики на профила: потоците на парите (Sankey), поръчките под прага по ЗОП и кой печели кога в общите процедури.
// Чисто SVG, без библиотеки. Рисуват се, когато станат видими; при „намалено движение“ – без анимация.
(() => {
  const NS = "http://www.w3.org/2000/svg";
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const css = getComputedStyle(document.documentElement);
  const v = (name) => css.getPropertyValue(name).trim();
  const PALETTE = ["--company", "--person", "--pep", "--family", "--donation", "--mgmt", "--offshore", "--own"].map(v);

  const el = (tag, attrs = {}, parent) => {
    const x = document.createElementNS(NS, tag);
    for (const k in attrs) x.setAttribute(k, attrs[k]);
    if (parent) parent.appendChild(x);
    return x;
  };
  const text = (parent, x, y, s, cls, anchor = "start") => {
    const t = el("text", { x, y, class: cls || "", "text-anchor": anchor }, parent);
    t.textContent = s;
    return t;
  };
  const cut = (s, k) => (s && s.length > k ? s.slice(0, k - 1) + "…" : s || "—");
  // надпис в SVG: дългият се съкращава, но целият е в <title> (подсказка при посочване)
  const label = (parent, x, y, s, k, cls, anchor) => {
    const t = text(parent, x, y, cut(s, k), cls, anchor);
    if (s && s.length > k) el("title", {}, t).textContent = s;
    return t;
  };
  // надпис до `lines` реда по думи (SVG не пренася сам); последният ред се съкращава, целият текст е в <title>
  const wrap = (parent, x, y, s, k, cls, anchor, lines = 2) => {
    const words = (s || "—").split(/\s+/), rows = [];
    for (const w of words) {
      const last = rows[rows.length - 1];
      if (last !== undefined && (last + " " + w).length <= k) rows[rows.length - 1] = last + " " + w;
      else rows.push(w);
    }
    const shown = rows.slice(0, lines);
    if (rows.length > lines) shown[lines - 1] = cut(rows.slice(lines - 1).join(" "), k);
    const t = text(parent, x, y, "", cls, anchor);
    shown.forEach((r, i) => (el("tspan", { x, dy: i ? "1.15em" : `${-(shown.length - 1) * 1.15}em` }, t).textContent = cut(r, k)));
    if (shown.join(" ") !== s) el("title", {}, t).textContent = s;
    return t;
  };
  const num = new Intl.NumberFormat("bg-BG", { maximumFractionDigits: 0 });
  const money = (x) =>
    x >= 1e6 ? `${(x / 1e6).toFixed(x >= 1e8 ? 0 : 1).replace(".", ",")} млн. €` : x >= 1e3 ? `${num.format(x / 1e3)} хил. €` : `${num.format(x)} €`;
  const full = (x) => `${num.format(x)} €`;
  const pct = (x) => `${Math.round(x * 100)}%`;
  const day = (s) => new Date(`${(s || "").slice(0, 10)}T00:00:00`);

  // подсказка: една за графиката, следва мишката
  function tooltip(box) {
    const tip = document.createElement("div");
    tip.className = "viz-tip";
    tip.hidden = true;
    box.appendChild(tip);
    return {
      show(e, lines) {
        tip.replaceChildren(...lines.map(([s, cls]) => Object.assign(document.createElement("div"), { textContent: s, className: cls || "" })));
        tip.hidden = false;
        const r = box.getBoundingClientRect();
        const x = Math.min(e.clientX - r.left + 14, r.width - tip.offsetWidth - 6);
        tip.style.left = `${Math.max(6, x)}px`;
        tip.style.top = `${e.clientY - r.top + 14}px`;
      },
      hide() { tip.hidden = true; },
    };
  }

  // рисува веднъж, когато графиката стане видима (табовете са скрити дотогава)
  function whenVisible(box, draw) {
    let done = false;
    const go = () => { if (!done) { done = true; draw(); } };
    if (!("IntersectionObserver" in window)) return go();
    const io = new IntersectionObserver((es) => es.some((x) => x.isIntersecting) && (io.disconnect(), go()), { threshold: 0.15 });
    io.observe(box);
  }

  // брояч, който „набира“ стойността
  function countUp(node, to, fmt, delay = 0) {
    if (still) return (node.textContent = fmt(to));
    node.textContent = fmt(0);
    setTimeout(() => {
      const t0 = performance.now(), dur = 900;
      const step = (t) => {
        const k = Math.min(1, (t - t0) / dur), e = 1 - Math.pow(1 - k, 3);
        node.textContent = fmt(to * e);
        if (k < 1) requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
    }, delay);
  }

  // скрит носител на обобщението: отива само в aria-label на графиката
  const capt = (box) => box.querySelector(".viz-cap") || (box._cap ||= document.createElement("p"));

  const reveal = (node, delay) => {
    if (still) return;
    node.classList.add("pre");
    setTimeout(() => node.classList.remove("pre"), 30 + delay);
  };

  async function load(box) {
    const inline = box.querySelector("script[type='application/json']");
    if (inline) return JSON.parse(inline.textContent);
    const id = box.dataset.id ? `/${encodeURIComponent(box.dataset.id).replace("%3A", ":")}` : "";
    const r = await fetch(`/api/${box.dataset.viz}${id}`);
    if (!r.ok) throw new Error(r.status);
    return r.json();
  }

  function empty(box, msg) {
    box.querySelector(".viz-body").replaceChildren(Object.assign(document.createElement("p"), { className: "muted small", textContent: msg }));
  }

  // ---------- 1. Потоците на парите: възложители → обектът → изпълнители ----------
  function flows(box, D) {
    const ins = D.in.top.slice(), outs = D.out.top.slice();
    if (D.in.other) ins.push({ name: `още ${D.in.other.k} възложители`, v: D.in.other.v, n: D.in.other.n, other: true });
    if (D.out.other) outs.push({ name: `още ${D.out.other.k} изпълнители`, v: D.out.other.v, n: D.out.other.n, other: true });
    if (!ins.length && !outs.length) return empty(box, "Няма поръчки.");
    const W = 1000, GAP = 8, SLOT = 48, TOP = 56;
    const sumIn = ins.reduce((a, x) => a + x.v, 0), sumOut = outs.reduce((a, x) => a + x.v, 0);
    // мащаб: най-голямата страна заема ~300 px; всеки възел има място поне за двата реда на надписа
    const k = 300 / Math.max(sumIn, sumOut, 1);
    const slots = (list) => list.map((x) => Math.max(x.v * k, SLOT));
    const span = (list) => slots(list).reduce((a, h) => a + h, 0) + GAP * Math.max(list.length - 1, 0);
    const inner = Math.max(span(ins), span(outs), Math.max(sumIn, sumOut) * k, 120);
    const H = TOP + inner + 18;
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "flows" });
    const tip = tooltip(box);
    const L1 = 300, C0 = 488, C1 = 512, R0 = 700;
    const centerH = Math.max(sumIn, sumOut) * k;
    const cy0 = TOP + (inner - centerH) / 2;

    // заглавия на колоните
    if (ins.length) {
      text(svg, L1 - 4, 18, "КОЙ ПЛАЩА НА НЕГО", "viz-h", "end");
      countUp(text(svg, L1 - 4, 34, "", "viz-total", "end"), sumIn, money, 200);
    }
    if (outs.length) {
      text(svg, R0 + 4, 18, "НА КОГО ПЛАЩА", "viz-h");
      countUp(text(svg, R0 + 4, 34, "", "viz-total"), sumOut, money, 200);
    }
    // централният възел
    const core = el("g", { class: "flow-core" }, svg);
    el("rect", { x: C0, y: cy0, width: C1 - C0, height: Math.max(centerH, 4), rx: 3 }, core);
    label(core, (C0 + C1) / 2, cy0 - 10, D.name, 38, "flow-core-name", "middle");

    const bands = [];
    const drawSide = (list, total, left) => {
      // възлите от едната страна, центрирани вертикално; лентите стигат до общия възел в същия ред
      const ss = slots(list);
      let y = TOP + (inner - span(list)) / 2;
      let cy = cy0 + (centerH - total * k) / 2;
      list.forEach((x, i) => {
        const bh = Math.max(x.v * k, 1.5), h = Math.max(bh, 2.5), share = total ? x.v / total : 0;
        const slot = ss[i], top = y;
        y = top + (slot - h) / 2; // възелът е в средата на реда си
        const color = x.other ? v("--muted") : PALETTE[i % PALETTE.length];
        const g = el("g", { class: `flow ${left ? "in" : "out"}${share >= 0.5 && !x.other ? " dominant" : ""}${x.other ? " other" : ""}` }, svg);
        const nx0 = left ? L1 - 8 : R0, nx1 = left ? L1 : R0 + 8;
        const ax = left ? L1 : R0, bx = left ? C0 : C1, mid = (ax + bx) / 2;
        const ya = y + (h - bh) / 2;
        const d = `M${ax},${ya} C${mid},${ya} ${mid},${cy} ${bx},${cy} L${bx},${cy + bh} C${mid},${cy + bh} ${mid},${ya + bh} ${ax},${ya + bh} Z`;
        el("path", { d, class: "flow-band", fill: color }, g);
        el("rect", { x: nx0, y, width: nx1 - nx0, height: h, rx: 2, fill: color, class: "flow-node" }, g);
        const lx = left ? L1 - 16 : R0 + 16, anchor = left ? "end" : "start", ly = y + h / 2;
        const name = wrap(g, lx, ly - 2, x.name, 30, "flow-name", anchor);
        const val = text(g, lx, ly + 13, "", "flow-val", anchor);
        val.textContent = `${money(x.v)} · ${pct(share)}${x.n ? ` · ${num.format(x.n)} поръчки` : ""}`;
        if (share >= 0.5 && !x.other) name.firstChild.textContent = `▲ ${name.firstChild.textContent}`;
        g.addEventListener("mousemove", (e) => tip.show(e, [
          [x.name, "tip-h"],
          [`${full(x.v)} (${pct(share)} от ${left ? "получените" : "възложените"})`],
          [x.n ? `${num.format(x.n)} поръчки${x.single ? `, ${x.single} с една оферта` : ""}` : "", "muted"],
          [share >= 0.5 && !x.other ? (left ? "Основният му възложител" : "Доминиращ доставчик: над половината от парите") : "", "warn-t"],
        ].filter((l) => l[0])));
        g.addEventListener("mouseleave", () => tip.hide());
        if (x.id && !x.other) {
          g.style.cursor = "pointer";
          g.addEventListener("click", () => (location.href = `/e/${encodeURIComponent(x.id)}`));
        }
        reveal(g, 80 * i + (left ? 0 : 120));
        bands.push(g);
        y = top + slot + GAP;
        cy += x.v * k;
      });
    };
    drawSide(ins, sumIn, true);
    drawSide(outs, sumOut, false);
    svg.addEventListener("mouseover", (e) => {
      const g = e.target.closest(".flow");
      bands.forEach((b) => b.classList.toggle("dim", !!g && b !== g));
    });
    svg.addEventListener("mouseleave", () => bands.forEach((b) => b.classList.remove("dim")));
    const top = [...D.out.top].sort((a, b) => b.v - a.v)[0];
    svg.setAttribute("aria-label", `Потоци на парите: получава ${money(sumIn)} от ${ins.length} възложители, възлага ${money(sumOut)} на ${outs.length} изпълнители` +
      (top && sumOut ? `; най-голям доставчик ${top.name} с ${pct(top.v / sumOut)}` : ""));
    box.querySelector(".viz-body").replaceChildren(svg);
  }

  // ---------- 2. Поръчки под прага: точка за поръчка, линии на праговете по ЗОП ----------
  function split(box, D) {
    const C = D.contracts;
    if (!C.length) return empty(box, "Няма поръчки със стойност и дата.");
    const W = 1000, H = 360, ML = 78, MR = 150, MT = 18, MB = 34;
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "split" });
    const tip = tooltip(box);
    const t0 = Math.min(...C.map((c) => day(c.date))), t1 = Math.max(...C.map((c) => day(c.date)));
    const pad = Math.max((t1 - t0) * 0.04, 30 * 864e5);
    const x = (d) => ML + ((day(d) - (t0 - pad)) / (t1 - t0 + 2 * pad)) * (W - ML - MR);
    const ymax = Math.max(D.thresholds[D.thresholds.length - 1] * 1.08, ...C.map((c) => c.v * 1.05));
    const y = (val) => MT + (1 - val / ymax) * (H - MT - MB);

    // години по оста
    const axis = el("g", { class: "axis" }, svg);
    for (let yr = new Date(t0 - pad).getFullYear() + 1; yr <= new Date(t1 + pad).getFullYear(); yr++) {
      const xx = x(`${yr}-01-01`);
      el("line", { x1: xx, x2: xx, y1: MT, y2: H - MB, class: "grid" }, axis);
      text(axis, xx, H - MB + 18, String(yr), "tick", "middle");
    }
    el("line", { x1: ML, x2: W - MR, y1: H - MB, y2: H - MB, class: "base" }, axis);
    text(axis, ML - 8, y(0) + 4, "0", "tick", "end");

    // праговете: зона 85–100% и линия
    D.thresholds.forEach((t, i) => {
      const g = el("g", { class: "limit" }, svg);
      el("rect", { x: ML, width: W - ML - MR, y: y(t), height: y(0.85 * t) - y(t), class: "zone" }, g);
      const ln = el("line", { x1: ML, x2: W - MR, y1: y(t), y2: y(t), class: "limit-line" }, g);
      text(g, W - MR + 8, y(t) + 4, `праг ${money(t)}`, "limit-label");
      text(g, W - MR + 8, y(t) + 17, `${num.format(Math.round(t * 1.95583))} лв.`, "tick");
      text(g, ML - 8, y(t) + 4, money(t), "tick", "end");
      if (!still) {
        ln.style.strokeDashoffset = W;
        setTimeout(() => (ln.style.strokeDashoffset = 0), 100 + i * 120);
      }
    });

    // точките: в зоната – цвят по възложител; останалите – сиви
    const buyers = [...new Set(C.filter((c) => c.near).map((c) => c.buyer_id || c.buyer))];
    const color = (c) => (c.near ? PALETTE[buyers.indexOf(c.buyer_id || c.buyer) % PALETTE.length] : v("--line2"));
    const dots = el("g", {}, svg);
    C.forEach((c, i) => {
      const cx = x(c.date), cy = y(c.v);
      const g = el("g", { class: `dot${c.near ? " near" : ""}` }, dots);
      if (c.near) el("circle", { cx, cy, r: 9, class: "halo", fill: color(c) }, g);
      const dot = el("circle", { cx, cy, r: c.near ? 5 : 3.5, fill: color(c) }, g);
      if (!still) {
        dot.style.transform = `translateY(${MT - cy}px)`;
        dot.style.opacity = 0;
        setTimeout(() => { dot.style.transform = ""; dot.style.opacity = ""; }, 300 + i * Math.min(25, 1500 / C.length));
      }
      g.addEventListener("mousemove", (e) => tip.show(e, [
        [c.buyer || "—", "tip-h"],
        [`${(c.date || "").slice(0, 10)} · ${full(c.v)}`],
        [c.near ? `${pct(c.v / c.near)} от прага ${money(c.near)}` : "", "warn-t"],
        [c.title || "—", "muted"],
      ].filter((l) => l[0])));
      g.addEventListener("mouseleave", () => tip.hide());
    });
    const near = C.filter((c) => c.near);
    const legend = box.querySelector(".viz-legend");
    legend.replaceChildren(...buyers.slice(0, 8).map((b, i) => {
      const s = document.createElement("span");
      const name = (C.find((c) => (c.buyer_id || c.buyer) === b) || {}).buyer || b;
      s.innerHTML = `<i style="background:${PALETTE[i % PALETTE.length]}"></i>`;
      s.append(`${name}: ${near.filter((c) => (c.buyer_id || c.buyer) === b).length}`);
      return s;
    }));
    capt(box).textContent =
      `${near.length} от ${C.length} поръчки са в зоната 85–100% под праг по ЗОП. Поредица такива от един възложител в рамките на година е сигнал за разбиване, не доказателство.`;
    svg.setAttribute("aria-label", capt(box).textContent);
    box.querySelector(".viz-body").replaceChildren(svg);
  }

  // ---------- 3. Кой печели кога: общите процедури с най-честите съперници ----------
  function rotation(box, D) {
    const N = D.notices, L = D.lanes;
    if (!N.length || L.length < 2) return empty(box, "Няма общи процедури с повтарящи се съперници.");
    const W = 1000, LW = 250, ROW = 40, TOP = 34, STRIP = 34;
    const step = Math.min(34, (W - LW - 24) / N.length);
    const H = TOP + L.length * ROW + STRIP + 18;
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "rotation" });
    const tip = tooltip(box);
    const laneY = (i) => TOP + i * ROW + ROW / 2;
    const idx = new Map(L.map((l, i) => [l.id, i]));
    const color = (i) => (i === 0 ? v("--accent") : PALETTE[(i - 1) % PALETTE.length]);
    const xs = (j) => LW + 12 + j * step + step / 2;

    // писти: име и колко е спечелил от общите
    L.forEach((l, i) => {
      const g = el("g", { class: `lane${i === 0 ? " me" : ""}` }, svg);
      el("line", { x1: LW, x2: W - 8, y1: laneY(i), y2: laneY(i), class: "lane-line" }, g);
      el("circle", { cx: 14, cy: laneY(i), r: 5, fill: color(i) }, g);
      const t = label(g, 26, laneY(i) - 2, l.name || l.id, 30, "lane-name");
      text(g, 26, laneY(i) + 13, `сам ${l.alone} · дели ${l.shared} · губи ${l.lost}`, "lane-meta");
      if (l.id && i > 0) {
        t.style.cursor = "pointer";
        t.addEventListener("click", () => (location.href = `/e/${encodeURIComponent(l.id)}`));
      }
    });
    // години отгоре
    let lastYear = "";
    N.forEach((n, j) => {
      const yr = (n.date || "").slice(0, 4);
      if (yr && yr !== lastYear) {
        el("line", { x1: xs(j) - step / 2, x2: xs(j) - step / 2, y1: TOP - 8, y2: H - 18, class: "year-line" }, svg);
        text(svg, xs(j) - step / 2 + 4, TOP - 14, yr, "tick");
        lastYear = yr;
      }
    });
    // процедурите: вертикална нишка между участниците. Плътен кръг – печели сам; малка точка с пръстен – дели
    // (обособени позиции: всеки печели своя част, не е съперничество); празен – губи
    const stripY = TOP + L.length * ROW + 8;
    text(svg, LW - 8, stripY + 14, "ПЕЧЕЛИ", "viz-h", "end");
    const cols = N.map((n, j) => {
      const shared = (n.winners || 0) > 1;
      const g = el("g", { class: `col${shared ? " shared" : ""}` }, svg);
      const lanes = n.bids.map((b) => idx.get(b.id)).filter((i) => i !== undefined);
      const y0 = laneY(Math.min(...lanes)), y1 = laneY(Math.max(...lanes));
      el("rect", { x: xs(j) - step / 2, y: TOP - 4, width: step, height: L.length * ROW + STRIP + 4, class: "col-hit" }, g);
      el("line", { x1: xs(j), x2: xs(j), y1: y0, y2: y1, class: "thread" }, g);
      const r = Math.max(3, Math.min(7, step * 0.32));
      const winners = [];
      n.bids.forEach((b) => {
        const i = idx.get(b.id);
        if (i === undefined) return;
        if (b.won) winners.push(i);
        if (b.won && shared) {
          el("circle", { cx: xs(j), cy: laneY(i), r: r + 1, fill: v("--bg"), stroke: color(i), "stroke-width": 1.2, class: "share-ring" }, g);
          el("circle", { cx: xs(j), cy: laneY(i), r: r * 0.5, fill: color(i) }, g);
        } else {
          el("circle", { cx: xs(j), cy: laneY(i), r, class: b.won ? "won" : "lost", fill: b.won ? color(i) : v("--bg"), stroke: color(i) }, g);
        }
      });
      // лентата: един победител – цял цвят (редуването се вижда като смяна на цветовете);
      // делена процедура – ивици с цветовете на победителите, сиво за победителите извън пистите
      const x0 = xs(j) - step / 2 + 1, w = Math.max(step - 2, 1);
      const parts = winners.length ? winners.map(color) : [v("--line")];
      if (shared && n.winners > winners.length) parts.push(v("--line2"));
      parts.forEach((c, p) => el("rect", { x: x0, y: stripY + (20 / parts.length) * p, width: w, height: 20 / parts.length, fill: c, class: "strip" }, g));
      const who = winners.map((i) => L[i].name || L[i].id);
      g.addEventListener("mousemove", (e) => tip.show(e, [
        [n.buyer || "възложител неизвестен", "tip-h"],
        [`${(n.date || "").slice(0, 10)} · ${n.notice}`, "mono"],
        [n.title || "—", "muted"],
        [shared ? `обособени позиции: ${n.winners} от ${n.bidders} участници печелят по част` : "", "warn-t"],
        [who.length ? `печели ${who.join(", ")}` : "печели друг участник", who.length ? "ok-t" : "muted"],
      ].filter((l) => l[0])));
      g.addEventListener("mouseleave", () => tip.hide());
      return g;
    });
    // възпроизвеждане отляво надясно
    const head = el("line", { x1: LW, x2: LW, y1: TOP - 8, y2: H - 18, class: "playhead" }, svg);
    const play = () => {
      if (still) return;
      const per = Math.max(18, Math.min(70, 3200 / N.length));
      cols.forEach((g, j) => {
        g.classList.add("pre");
        setTimeout(() => {
          g.classList.remove("pre");
          head.setAttribute("x1", xs(j) + step / 2);
          head.setAttribute("x2", xs(j) + step / 2);
        }, 200 + j * per);
      });
      head.classList.add("on");
      setTimeout(() => head.classList.remove("on"), 400 + N.length * per);
    };
    const replay = box.querySelector(".viz-replay");
    if (replay) { replay.hidden = still; replay.onclick = play; }
    const legend = box.querySelector(".viz-legend");
    if (legend) legend.innerHTML =
      '<span><i class="lg won"></i>печели сам</span><span><i class="lg shared"></i>дели (обособени позиции)</span><span><i class="lg lost"></i>губи</span>';
    const sharedN = N.filter((n) => (n.winners || 0) > 1).length, real = N.length - sharedN;
    const leader = L.reduce((a, l, i) => (l.alone > L[a].alone ? i : a), 0);
    capt(box).textContent =
      `${N.length} общи процедури${D.skipped ? ` (последните; по-старите ${D.skipped} не са показани)` : ""}. ` +
      `${sharedN} са с обособени позиции: всеки печели своя част, затова там няма истинско съперничество. ` +
      (real
        ? `В останалите ${real} печели един; най-често ${L[leader].name || L[leader].id} (${L[leader].alone}). Редуване на цветовете там е сигнал за проверка, не доказателство.`
        : "Няма процедура с един победител, затова редуване не може да се прецени.");
    svg.setAttribute("aria-label", capt(box).textContent);
    box.querySelector(".viz-body").replaceChildren(svg);
    play();
  }

  // ---------- 4. Парите по месеци: стълбове със сумата, линия с дела на поръчките с една оферта ----------
  function months(box, M) {
    if (!M.length) return empty(box, "Няма поръчки.");
    const W = 1000, H = 300, ML = 70, MR = 52, MT = 16, MB = 30;
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "months" });
    const tip = tooltip(box);
    const defs = el("defs", {}, svg);
    const grad = el("linearGradient", { id: "mbar", x1: 0, y1: 0, x2: 0, y2: 1 }, defs);
    el("stop", { offset: "0%", "stop-color": v("--accent"), "stop-opacity": 0.95 }, grad);
    el("stop", { offset: "100%", "stop-color": v("--accent"), "stop-opacity": 0.18 }, grad);
    // мащаб до 97-ия процентил: единични огромни месеци не смачкват останалите (отрязаните са отбелязани)
    const vs = M.map((m) => m.v || 0).sort((a, b) => a - b);
    const cap = Math.max(vs[Math.floor(vs.length * 0.97)] || 1, 1);
    const bw = (W - ML - MR) / M.length;
    const x = (i) => ML + i * bw;
    const y = (val) => MT + (1 - Math.min(val, cap) / cap) * (H - MT - MB);
    const yp = (p) => MT + (1 - p) * (H - MT - MB);
    const axis = el("g", { class: "axis" }, svg);
    [0.25, 0.5, 0.75, 1].forEach((f) => {
      el("line", { x1: ML, x2: W - MR, y1: y(cap * f), y2: y(cap * f), class: "grid" }, axis);
      text(axis, ML - 8, y(cap * f) + 4, money(cap * f), "tick", "end");
      text(axis, W - MR + 8, yp(f) + 4, pct(f), "tick pct");
    });
    M.forEach((m, i) => {
      if (m.m.endsWith("-01")) {
        el("line", { x1: x(i), x2: x(i), y1: MT, y2: H - MB, class: "year" }, axis);
        text(axis, x(i) + 4, H - MB + 18, m.m.slice(0, 4), "tick");
      }
    });
    const bars = el("g", {}, svg);
    M.forEach((m, i) => {
      const h = H - MB - y(m.v || 0);
      const r = el("rect", { x: x(i) + bw * 0.12, width: bw * 0.76, y: H - MB - h, height: h, rx: Math.min(2, bw / 4), fill: "url(#mbar)", class: "mbar" }, bars);
      if ((m.v || 0) > cap) el("text", { x: x(i) + bw / 2, y: MT - 3, "text-anchor": "middle", class: "clip-mark" }, bars).textContent = "▲";
      if (!still) {
        r.style.transform = "scaleY(0)";
        setTimeout(() => (r.style.transform = ""), 80 + i * Math.min(14, 900 / M.length));
      }
    });
    // делът с една оферта: светеща линия
    const pts = M.map((m, i) => (m.single == null ? null : [x(i) + bw / 2, yp(m.single)])).filter(Boolean);
    const line = el("path", { d: "M" + pts.map((p) => p.join(",")).join(" L"), class: "single-line" }, svg);
    if (!still) {
      const len = line.getTotalLength();
      line.style.strokeDasharray = len;
      line.style.strokeDashoffset = len;
      setTimeout(() => (line.style.strokeDashoffset = 0), 700);
    }
    const hover = el("rect", { x: 0, y: MT, width: bw, height: H - MT - MB, class: "m-hover" }, svg);
    const dot = el("circle", { r: 4, class: "m-dot" }, svg);
    svg.addEventListener("mousemove", (e) => {
      const p = svg.createSVGPoint();
      p.x = e.clientX; p.y = e.clientY;
      const lx = p.matrixTransform(svg.getScreenCTM().inverse()).x;
      const i = Math.max(0, Math.min(M.length - 1, Math.floor((lx - ML) / bw)));
      const m = M[i];
      hover.setAttribute("x", x(i));
      hover.style.opacity = 1;
      if (m.single != null) { dot.setAttribute("cx", x(i) + bw / 2); dot.setAttribute("cy", yp(m.single)); dot.style.opacity = 1; } else dot.style.opacity = 0;
      tip.show(e, [[m.m, "tip-h"], [`${full(m.v || 0)} · ${num.format(m.n)} поръчки`],
        [m.single != null ? `с една оферта: ${pct(m.single)}` : "", "warn-t"]].filter((l) => l[0]));
    });
    svg.addEventListener("mouseleave", () => { tip.hide(); hover.style.opacity = 0; dot.style.opacity = 0; });
    const peak = M.reduce((a, m) => ((m.v || 0) > (a.v || 0) ? m : a), M[0]);
    const avg = (xs) => { const s = xs.filter((m) => m.single != null); return s.length ? s.reduce((a, m) => a + m.single, 0) / s.length : null; };
    const last = avg(M.slice(-12)), prev = avg(M.slice(-24, -12));
    capt(box).textContent = `Най-много за месец: ${peak.m} (${money(peak.v || 0)}).` +
      (last != null && prev != null ? ` Дял с една оферта за последните 12 месеца: ${pct(last)} (година по-рано ${pct(prev)}).` : "");
    svg.setAttribute("aria-label", capt(box).textContent);
    box.querySelector(".viz-body").replaceChildren(svg);
  }

  // ---------- 5. Парите във времето: учредяване, хора (периоди), поръчки и еврофондове ----------
  function timeline(box, D) {
    const money_ = [...D.contracts.map((c) => ({ ...c, kind: "c" })), ...D.eu.map((p) => ({ ...p, kind: "eu" }))].filter((m) => m.date);
    if (!money_.length) return empty(box, "Няма поръчки и еврофондове с дата.");
    const people = D.people.slice().reverse();
    const W = 1000, LW = 190, MR = 20, ROW = 18, PT = 22, MONEY = 190, MB = 28;
    const H = PT + people.length * ROW + 14 + MONEY + MB;
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "tline" });
    const tip = tooltip(box);
    const now = new Date();
    const dates = [...money_.map((m) => day(m.date)), ...people.map((p) => day(p.since)).filter((d) => !isNaN(d))];
    if (D.registered) dates.push(day(D.registered));
    const t0 = new Date(Math.min(...dates) - 120 * 864e5), t1 = now;
    const x = (d) => LW + ((day(d) - t0) / (t1 - t0)) * (W - LW - MR);
    const xd = (d) => LW + ((d - t0) / (t1 - t0)) * (W - LW - MR);
    const axis = el("g", { class: "axis" }, svg);
    for (let yr = t0.getFullYear() + 1; yr <= t1.getFullYear(); yr++) {
      const xx = x(`${yr}-01-01`);
      el("line", { x1: xx, x2: xx, y1: PT - 6, y2: H - MB, class: "grid" }, axis);
      text(axis, xx, H - MB + 18, String(yr), "tick", "middle");
    }
    // хората: лента от вписването до заличаването (или днес)
    const changes = [];
    people.forEach((p, i) => {
      const yy = PT + i * ROW;
      const a = p.since ? day(p.since) : t0, b = p.until ? day(p.until) : now;
      const own = p.group === "own";
      if (own && p.since) changes.push(day(p.since));
      const g = el("g", { class: `person ${own ? "own" : "mgmt"}` }, svg);
      label(g, LW - 10, yy + 12, p.name, 26, "p-name", "end");
      const bar = el("rect", { x: xd(a), y: yy + 4, width: Math.max(xd(b) - xd(a), 3), height: ROW - 8, rx: 4, class: "p-bar" }, g);
      if (!still) { bar.style.transform = "scaleX(0)"; setTimeout(() => (bar.style.transform = ""), 100 + i * 70); }
      g.addEventListener("mousemove", (e) => tip.show(e, [[p.name, "tip-h"], [p.role], [`${(p.since || "?").slice(0, 10)} – ${p.until ? p.until.slice(0, 10) : "сега"}`, "mono"]]));
      g.addEventListener("mouseleave", () => tip.hide());
    });
    const my0 = PT + people.length * ROW + 14, my1 = my0 + MONEY;
    el("rect", { x: LW, y: my0, width: W - LW - MR, height: MONEY, class: "money-bg" }, svg);
    text(svg, LW - 10, my0 + 14, "ПАРИ", "viz-h", "end");
    // вписване и смяна на собственика: вертикални маркери
    const reg = D.registered ? day(D.registered) : null;
    if (reg) {
      el("line", { x1: xd(reg), x2: xd(reg), y1: PT - 6, y2: my1, class: "reg-line" }, svg);
      text(svg, xd(reg) + 5, my1 - 6, `вписана ${D.registered.slice(0, 10)}`, "reg-label");
    }
    changes.forEach((d) => el("line", { x1: xd(d), x2: xd(d), y1: my0, y2: my1, class: "own-line" }, svg));
    // парите: логаритмична скала (от хиляди до милиони); „бързите“ – до 180 дни след вписването или 90 след нов собственик
    const vmax = Math.max(...money_.map((m) => m.v)), vmin = Math.max(Math.min(...money_.map((m) => m.v)), 100);
    const ly = (val) => my1 - 14 - ((Math.log10(Math.max(val, vmin)) - Math.log10(vmin)) / Math.max(Math.log10(vmax) - Math.log10(vmin), 1)) * (MONEY - 30);
    const fast = (m) => {
      const d = day(m.date);
      if (reg && d >= reg && d - reg <= 180 * 864e5) return "до 180 дни след вписването";
      if (changes.some((c) => d >= c && d - c <= 90 * 864e5)) return "до 90 дни след нов собственик";
      return "";
    };
    const sorted = money_.slice().sort((a, b) => day(a.date) - day(b.date));
    const rr = (val) => 3 + 15 * Math.sqrt(val / vmax);
    sorted.forEach((m, i) => {
      const cx = x(m.date), cy = ly(m.v), why = fast(m);
      const g = el("g", { class: `bubble ${m.kind}${why ? " fast" : ""}` }, svg);
      if (why) el("circle", { cx, cy, r: rr(m.v) + 5, class: "fast-ring" }, g);
      if (m.kind === "eu") {
        const s = rr(m.v) * 1.2;
        el("path", { d: `M${cx},${cy - s} L${cx + s},${cy} L${cx},${cy + s} L${cx - s},${cy} Z`, class: "mark" }, g);
      } else el("circle", { cx, cy, r: rr(m.v), class: "mark" }, g);
      if (!still) { g.style.opacity = 0; g.style.transform = "scale(.2)"; setTimeout(() => { g.style.opacity = ""; g.style.transform = ""; }, 500 + i * Math.min(30, 1600 / sorted.length)); }
      g.addEventListener("mousemove", (e) => tip.show(e, [
        [m.kind === "eu" ? "Еврофондове" : (m.buyer || "Поръчка"), "tip-h"],
        [`${(m.date || "").slice(0, 10)} · ${full(m.v)}${m.kind === "c" && m.bids === 1 ? " · една оферта" : ""}`],
        [why, "warn-t"], [m.title || "—", "muted"],
      ].filter((l) => l[0])));
      g.addEventListener("mouseleave", () => tip.hide());
    });
    const nFast = sorted.filter((m) => fast(m)).length;
    box.querySelector(".viz-legend").innerHTML =
      '<span><i style="background:var(--accent)"></i>поръчка</span><span><i style="background:var(--pep);border-radius:2px;transform:rotate(45deg)"></i>еврофондове</span>' +
      '<span><i style="background:var(--own)"></i>собственик</span><span><i style="background:var(--mgmt)"></i>управа</span>' +
      '<span><i style="background:transparent;border:1.5px solid var(--warn)"></i>скоро след вписване / нов собственик</span>';
    capt(box).textContent = `${sorted.length} плащания, размерът е по сумата.` +
      (nFast ? ` ${nFast} идват скоро след вписването или след нов собственик: сигнал за проверка, не доказателство.` : "") +
      (reg ? "" : " Датата на вписване не е известна (в отворените данни на ТР има само промените от 2021 г.).");
    svg.setAttribute("aria-label", capt(box).textContent);
    box.querySelector(".viz-body").replaceChildren(svg);
  }

  // ---------- 6. Флаговете по вид: хоризонтални стълбове, клик филтрира списъка ----------
  const FLAG_GROUPS = {
    politics: ["pep", "declared", "own_institution", "local_politician", "local_contract", "revolving_door", "mp_interest", "pep_money", "pep_family", "pep_risk", "kpk_stake_relative", "media_political", "official_owner_at_contract"],
    tenders: ["single_bid", "single_bid_pair", "new_winner", "concentration", "split_threshold", "collusion", "bid_rotation", "cover_bidder", "owner_before_win", "small_staff", "eu_new"],
    ownership: ["offshore", "offshore_leaks", "mass_address", "many_roles", "owner_churn", "liquidation", "phoenix", "family_transfer", "parked_ownership"],
    money: ["donor", "donor_money", "donation_then_contract", "donation_to_ruling"],
    sanctions: ["sanctioned", "terror"],
  };
  const GROUP_NAMES = { politics: "политика", tenders: "поръчки", ownership: "собственост", money: "дарения", sanctions: "санкции" };
  const GROUP_COLORS = { politics: "--pep", tenders: "--accent", ownership: "--company", money: "--donation", sanctions: "--danger" };
  function flagbars(box, D) {
    const rows = D.counts.slice().sort((a, b) => b.n - a.n);
    if (!rows.length) return empty(box, "Няма флагове.");
    const group = (c) => Object.keys(FLAG_GROUPS).find((g) => FLAG_GROUPS[g].includes(c)) || "tenders";
    // две колони, ниски редове: цялата графика е колкото половин екран
    const W = 1000, CW = 500, LW = 250, ROW = 15, half = Math.ceil(rows.length / 2), H = half * ROW + 4;
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "flagbars" });
    const max = Math.sqrt(rows[0].n);
    rows.forEach((r, i) => {
      const cx = i < half ? 0 : CW, yy = 2 + (i % half) * ROW, w = (Math.sqrt(r.n) / max) * (CW - LW - 64);
      const col = v(GROUP_COLORS[group(r.code)]);
      const a = el("a", { href: `/flags?code=${encodeURIComponent(r.code)}#list`, class: `fbar${D.code === r.code ? " sel" : ""}` }, svg);
      el("rect", { x: cx, y: yy, width: CW - 8, height: ROW, rx: 3, class: "fbar-hit" }, a);
      label(a, cx + LW - 8, yy + 11, D.names[r.code] || r.code, 40, "fbar-name", "end");
      const bar = el("rect", { x: cx + LW, y: yy + 3, width: Math.max(w, 2), height: ROW - 6, rx: 2, fill: col, class: "fbar-bar" }, a);
      const n = text(a, cx + LW + Math.max(w, 2) + 6, yy + 11, "", "fbar-n");
      countUp(n, r.n, (x) => num.format(x), 100 + i * 25);
      if (!still) { bar.style.transform = "scaleX(0)"; setTimeout(() => (bar.style.transform = ""), 100 + i * 25); }
    });
    box.querySelector(".viz-legend").innerHTML = Object.keys(GROUP_NAMES)
      .map((g) => `<span><i style="background:var(${GROUP_COLORS[g]})"></i>${GROUP_NAMES[g]}</span>`).join("");
    svg.setAttribute("aria-label", rows.map((r) => `${D.names[r.code] || r.code}: ${r.n}`).join("; "));
    box.querySelector(".viz-body").replaceChildren(svg);
  }

  // ---------- 7. Къде конкуренцията е най-слаба: класация на възложителите ----------
  // Оценка = дял на най-големия доставчик × дял с една оферта; само възложители с поне 1 млн. €, за да няма шум.
  function buyers(box, R) {
    const pts = R.filter((r) => r.v >= 1e6).map((r) => ({ ...r, a: Math.min((r.top || 0) / r.v, 1), b: r.single_rate || 0 }))
      .map((p) => ({ ...p, s: p.a * p.b })).sort((x, y) => y.s - x.s).slice(0, 15);
    if (!pts.length) return empty(box, "Няма възложители над 1 млн. €.");
    // средните за всички възложители над 1 млн. €: бялата черта на лентите
    const big = R.filter((r) => r.v >= 1e6);
    const avgA = big.reduce((a, r) => a + Math.min((r.top || 0) / r.v, 1), 0) / big.length;
    const avgB = big.reduce((a, r) => a + (r.single_rate || 0), 0) / big.length;
    const W = 1000, ROW = 34, TOP = 30, H = TOP + pts.length * ROW + 6;
    const NX = 0, AX = 400, BX = 640, BW = 190, VX = 990;
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "rank" });
    const tip = tooltip(box);
    text(svg, NX, 16, "ВЪЗЛОЖИТЕЛ", "viz-h");
    text(svg, AX, 16, "НАЙ-ГОЛЕМИЯТ ДОСТАВЧИК", "viz-h");
    text(svg, BX, 16, "С ЕДНА ОФЕРТА", "viz-h");
    text(svg, VX, 16, "ВЪЗЛОЖЕНИ", "viz-h", "end");
    text(svg, AX + BW + 8, 16, `средно ${pct(avgA)}`, "viz-h");
    text(svg, BX + BW + 8, 16, `средно ${pct(avgB)}`, "viz-h");
    pts.forEach((p, i) => {
      const y = TOP + i * ROW;
      const g = el("g", { class: "rank-row" }, svg);
      el("rect", { x: 0, y: y - 4, width: W, height: ROW - 2, rx: 4, class: "rank-hit" }, g);
      text(g, NX, y + 17, `${i + 1}.`, "rank-i");
      label(g, NX + 26, y + 17, p.buyer_name, 44, "rank-name");
      [[AX, p.a], [BX, p.b]].forEach(([x0, f], k) => {
        el("rect", { x: x0, y: y + 8, width: BW, height: 12, rx: 6, class: "gauge-bg" }, g);
        const bar = el("rect", { x: x0, y: y + 8, width: Math.max(f * BW, 3), height: 12, rx: 6, class: `gauge${f >= 0.5 ? " hot" : ""}` }, g);
        el("line", { x1: x0 + BW / 2, x2: x0 + BW / 2, y1: y + 5, y2: y + 23, class: "gauge-mid" }, g);
        const avg = k ? avgB : avgA;
        el("line", { x1: x0 + avg * BW, x2: x0 + avg * BW, y1: y + 4, y2: y + 24, class: "gauge-avg" }, g);
        const t = text(g, x0 + BW + 8, y + 18, "", `gauge-n${f >= 0.5 ? " hot" : ""}`);
        countUp(t, f, pct, 150 + i * 50);
        if (!still) { bar.style.transform = "scaleX(0)"; setTimeout(() => (bar.style.transform = ""), 150 + i * 50 + k * 120); }
      });
      text(g, VX, y + 18, money(p.v), "rank-v", "end");
      g.addEventListener("mousemove", (e) => tip.show(e, [[p.buyer_name, "tip-h"],
        [`${full(p.v)} · ${num.format(p.n)} поръчки · ${p.suppliers} доставчици`],
        [`най-големият доставчик взима ${pct(p.a)}; ${pct(p.b)} от поръчките са с една оферта`, "warn-t"]]));
      g.addEventListener("mouseleave", () => tip.hide());
      g.addEventListener("click", () => (location.href = `/e/${encodeURIComponent(p.buyer_id)}`));
    });
    capt(box).textContent = "Подредени по дял на най-големия доставчик × дял с една оферта; възложители с поне 1 млн. €. " +
      "Чертата е на 50%. Кликнете ред, за да отворите възложителя. Сигнал за проверка, не доказателство.";
    svg.setAttribute("aria-label", pts.map((p, i) => `${i + 1}. ${p.buyer_name}: ${pct(p.a)} най-големия доставчик, ${pct(p.b)} една оферта`).join("; "));
    box.querySelector(".viz-body").replaceChildren(svg);
  }

  // ---------- Възложител × изпълнители по години: топлинна карта ----------
  function heatmap(box, D) {
    const S = D.suppliers, Y = D.years;
    if (!S.length) return empty(box, "Няма поръчки.");
    const ML = 250, CW = 56, RH = 26, TOP = 26;
    const W = ML + Y.length * CW + 8, H = TOP + S.length * RH + 6;
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "heat" }, null);
    svg.style.minWidth = `${Math.min(W, 640)}px`;
    const tip = tooltip(box);
    const max = Math.max(...S.flatMap((s) => s.cells.map((c) => c.v)));
    Y.forEach((y, j) => text(svg, ML + j * CW + CW / 2, 16, y, "viz-h", "middle"));
    S.forEach((s, i) => {
      const g = el("g", { class: "heat-row" }, svg), y = TOP + i * RH;
      const by = Object.fromEntries(s.cells.map((c) => [c.y, c]));
      label(g, ML - 10, y + RH / 2 + 4, s.name, 34, "flow-name", "end");
      Y.forEach((yr, j) => {
        const c = by[yr], x = ML + j * CW;
        const r = el("rect", { x: x + 1, y: y + 1, width: CW - 2, height: RH - 2, rx: 3, class: c ? "heat-cell" : "heat-none" }, g);
        if (!c) return;
        r.setAttribute("fill-opacity", (0.14 + 0.86 * Math.sqrt(c.v / max)).toFixed(2));
        r.addEventListener("mousemove", (e) => tip.show(e, [[s.name, "tip-h"], [`${yr}: ${full(c.v)}`], [`${num.format(c.n)} поръчки`, "muted"]]));
        r.addEventListener("mouseleave", () => tip.hide());
      });
      g.style.cursor = "pointer";
      g.addEventListener("click", () => (location.href = `/e/${encodeURIComponent(s.id)}`));
      reveal(g, 30 * i);
    });
    svg.setAttribute("aria-label", `Възложител по доставчици и години: ${S.map((s) => `${s.name} ${money(s.v)}`).join("; ")}`);
    const body = box.querySelector(".viz-body");
    body.style.overflowX = "auto";
    body.replaceChildren(svg);
  }

  // ---------- История: всяка роля е лента от началото до края (или днес); поръчките са чертички отдолу ----------
  const ROLE_COLOR = { own: "--own", mgmt: "--mgmt", debt: "--debt", donation: "--donation", post: "--pep" };
  const ROLE_NAME = { own: "собственост", mgmt: "управа", post: "длъжност", debt: "запори и залози", donation: "дарения" };
  const SHOW = 40; // първите роли; останалите – с бутон
  function history(box, D, all) {
    const R = D.roles, C = D.contracts || [];
    if (!R.length && !C.length) return empty(box, "Няма роли и поръчки.");
    const dt = (s) => { if (!s) return null; const d = day(s.length === 4 ? `${s}-01-01` : s); return isNaN(d) ? null : d; };
    const rows = all ? R : R.slice(0, SHOW);
    const W = 1000, LW = 300, MR = 16, ROW = 18, PT = 6, TK = C.length ? 30 : 0, MB = 22;
    const H = PT + rows.length * ROW + TK + MB;
    const now = new Date();
    const known = [...R.flatMap((r) => [dt(r.since), dt(r.until)]), ...C.map((c) => dt(c.date))].filter(Boolean);
    const t0 = new Date(Math.min(now - 365 * 864e5, ...known) - 180 * 864e5), t1 = now;
    const xd = (d) => LW + ((d - t0) / (t1 - t0)) * (W - LW - MR);
    const svg = el("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", class: "tline hist" });
    const tip = tooltip(box);
    const y0 = t0.getFullYear() + 1, step = Math.max(1, Math.ceil((t1.getFullYear() - y0) / 15));
    for (let yr = y0; yr <= t1.getFullYear(); yr += step) {
      const xx = xd(new Date(yr, 0, 1));
      el("line", { x1: xx, x2: xx, y1: 0, y2: H - MB, class: "grid" }, svg);
      text(svg, xx, H - MB + 16, String(yr), "tick", "middle");
    }
    rows.forEach((r, i) => {
      const yy = PT + i * ROW, a = dt(r.since), b = dt(r.until) || now;
      const g = el("g", { class: `hist-row${a ? "" : " unknown"}${r.until ? " ended" : ""}` }, svg);
      const lab = r.id ? el("a", { href: `/e/${encodeURIComponent(r.id)}` }, g) : g;
      const t = text(lab, LW - 8, yy + 12, "", "p-name", "end");
      t.textContent = cut(r.id ? r.name : "", 26);
      el("tspan", { class: "muted-t" }, t).textContent = ` ${cut(r.role, r.id ? 18 : 44)}`;
      el("title", {}, t).textContent = `${r.id ? r.name : ""} ${r.role}`;
      const x1 = a ? xd(a) : LW, bar = el("rect", { x: x1, y: yy + 4, width: Math.max(xd(b) - x1, 3), height: ROW - 8, rx: 3, class: "h-bar" }, g);
      bar.style.setProperty("--c", `var(${ROLE_COLOR[r.group] || "--muted"})`);
      if (!a) text(g, LW + 3, yy + 12, "?", "h-q");
      g.addEventListener("mousemove", (e) => tip.show(e, [[r.name || r.role, "tip-h"], [r.role],
        [`${a ? r.since.slice(0, 10) : "? (началото не е известно)"} – ${r.until ? r.until.slice(0, 10) : "сега"}`, "mono"]]));
      g.addEventListener("mouseleave", () => tip.hide());
    });
    if (C.length) {
      const ty = PT + rows.length * ROW + 6;
      text(svg, LW - 8, ty + 14, `поръчки (${C.length})`, "viz-h", "end");
      C.forEach((c) => {
        const d = dt(c.date);
        if (!d) return;
        const ln = el("line", { x1: xd(d), x2: xd(d), y1: ty, y2: ty + 20, class: "h-tick" }, svg);
        el("title", {}, ln).textContent = `${c.date.slice(0, 10)} · ${full(c.v || 0)} · ${c.buyer || ""}`;
      });
    }
    const groups = [...new Set(R.map((r) => r.group))];
    box.querySelector(".viz-legend").innerHTML = groups.map((g) => `<span><i style="background:var(${ROLE_COLOR[g] || "--muted"})"></i>${ROLE_NAME[g] || g}</span>`).join("") +
      (R.some((r) => !dt(r.since)) ? '<span><i style="background:transparent;border:1.5px dashed var(--muted)"></i>? началото не е известно</span>' : "") +
      (C.length ? '<span><i style="background:var(--accent);border-radius:0;width:2px"></i>поръчка</span>' : "");
    svg.setAttribute("aria-label", `${R.length} роли във времето${C.length ? ` и ${C.length} поръчки` : ""}: ` + rows.slice(0, 15).map((r) => `${r.name || ""} ${r.role} ${r.since || "?"} – ${r.until || "сега"}`).join("; "));
    const body = box.querySelector(".viz-body");
    body.style.maxHeight = all ? "75vh" : "";
    body.style.overflowY = all ? "auto" : "";
    body.replaceChildren(svg);
    if (!all && R.length > SHOW) {
      const more = Object.assign(document.createElement("button"), { type: "button", className: "ghost", textContent: `Покажи всички ${R.length} роли` });
      more.addEventListener("click", () => history(box, D, true));
      body.appendChild(more);
    }
  }

  const DRAW = { flows, heatmap, split, rotation, months, timeline, flagbars, buyers, history };
  document.querySelectorAll(".viz[data-viz]").forEach((box) => whenVisible(box, async () => {
    try {
      DRAW[box.dataset.viz](box, await load(box));
    } catch (e) {
      empty(box, "Графиката не можа да се зареди.");
    }
  }));
})();
