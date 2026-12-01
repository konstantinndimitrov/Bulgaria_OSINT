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

  const reveal = (node, delay) => {
    if (still) return;
    node.classList.add("pre");
    setTimeout(() => node.classList.remove("pre"), 30 + delay);
  };

  async function load(box) {
    const r = await fetch(`/api/${box.dataset.viz}/${encodeURIComponent(box.dataset.id).replace("%3A", ":")}`);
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
    const W = 1000, GAP = 8, SLOT = 34, TOP = 48;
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
    text(core, (C0 + C1) / 2, cy0 - 10, cut(D.name, 38), "flow-core-name", "middle");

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
        const name = text(g, lx, ly - 2, cut(x.name, 36), "flow-name", anchor);
        const val = text(g, lx, ly + 13, "", "flow-val", anchor);
        val.textContent = `${money(x.v)} · ${pct(share)}${x.n ? ` · ${num.format(x.n)} поръчки` : ""}`;
        if (share >= 0.5 && !x.other) name.textContent = `▲ ${name.textContent}`;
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
        [cut(c.title, 110), "muted"],
      ].filter((l) => l[0])));
      g.addEventListener("mouseleave", () => tip.hide());
    });
    const near = C.filter((c) => c.near);
    const legend = box.querySelector(".viz-legend");
    legend.replaceChildren(...buyers.slice(0, 8).map((b, i) => {
      const s = document.createElement("span");
      const name = (C.find((c) => (c.buyer_id || c.buyer) === b) || {}).buyer || b;
      s.innerHTML = `<i style="background:${PALETTE[i % PALETTE.length]}"></i>`;
      s.append(`${cut(name, 40)}: ${near.filter((c) => (c.buyer_id || c.buyer) === b).length}`);
      return s;
    }));
    box.querySelector(".viz-cap").textContent =
      `${near.length} от ${C.length} поръчки са в зоната 85–100% под праг по ЗОП. Поредица такива от един възложител в рамките на година е сигнал за разбиване, не доказателство.`;
    svg.setAttribute("aria-label", box.querySelector(".viz-cap").textContent);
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
      const t = text(g, 26, laneY(i) - 2, cut(l.name || l.id, 30), "lane-name");
      text(g, 26, laneY(i) + 13, `печели ${l.wins} от ${i === 0 ? N.length : l.shared} общи`, "lane-meta");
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
    // процедурите: вертикална нишка между участниците; запълнен кръг – печели, празен – губи
    const stripY = TOP + L.length * ROW + 8;
    text(svg, LW - 8, stripY + 14, "ПОБЕДИТЕЛ", "viz-h", "end");
    const cols = N.map((n, j) => {
      const g = el("g", { class: "col" }, svg);
      const lanes = n.bids.map((b) => idx.get(b.id)).filter((i) => i !== undefined);
      const y0 = laneY(Math.min(...lanes)), y1 = laneY(Math.max(...lanes));
      el("rect", { x: xs(j) - step / 2, y: TOP - 4, width: step, height: L.length * ROW + STRIP + 4, class: "col-hit" }, g);
      el("line", { x1: xs(j), x2: xs(j), y1: y0, y2: y1, class: "thread" }, g);
      const r = Math.max(3, Math.min(7, step * 0.32));
      let winner = null;
      n.bids.forEach((b) => {
        const i = idx.get(b.id);
        if (i === undefined) return;
        if (b.won) winner = i;
        el("circle", { cx: xs(j), cy: laneY(i), r, class: b.won ? "won" : "lost", fill: b.won ? color(i) : v("--bg"), stroke: color(i) }, g);
      });
      // лента с победителя: редуването се вижда като смяна на цветовете
      el("rect", { x: xs(j) - step / 2 + 1, y: stripY, width: Math.max(step - 2, 1), height: 20, rx: 2,
        fill: winner === null ? v("--line") : color(winner), class: "strip" }, g);
      g.addEventListener("mousemove", (e) => tip.show(e, [
        [n.buyer || "възложител неизвестен", "tip-h"],
        [`${(n.date || "").slice(0, 10)} · ${n.notice}`, "mono"],
        [cut(n.title, 110), "muted"],
        [winner === null ? "печели друг участник" : `печели ${L[winner].name || L[winner].id}`, winner === null ? "muted" : "ok-t"],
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
    const leader = L.reduce((a, l, i) => (l.wins > L[a].wins ? i : a), 0);
    box.querySelector(".viz-cap").textContent =
      `${N.length} общи процедури${D.skipped ? ` (последните; по-старите ${D.skipped} не са показани)` : ""}. ` +
      `Най-много печели ${L[leader].name || L[leader].id} (${L[leader].wins}). Редуването на цветовете в долната лента е сигнал за проверка, не доказателство.`;
    svg.setAttribute("aria-label", box.querySelector(".viz-cap").textContent);
    box.querySelector(".viz-body").replaceChildren(svg);
    play();
  }

  const DRAW = { flows, split, rotation };
  document.querySelectorAll(".viz[data-viz]").forEach((box) => whenVisible(box, async () => {
    try {
      DRAW[box.dataset.viz](box, await load(box));
    } catch (e) {
      empty(box, "Графиката не можа да се зареди.");
    }
  }));
})();
