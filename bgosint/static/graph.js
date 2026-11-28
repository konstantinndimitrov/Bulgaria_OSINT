const css = (v) => getComputedStyle(document.documentElement).getPropertyValue(v).trim();

function draw(container, elements) {
  return cytoscape({
    container, elements, maxZoom: 1.5, minZoom: 0.1,
    layout: { name: "breadthfirst", roots: "node[?hl]", padding: 40, spacingFactor: 1.3 },
    style: [
      { selector: "node", style: { label: "data(label)", color: css("--text"), "font-size": 11, "font-family": "monospace",
        "text-valign": "bottom", "text-margin-y": 4, width: 18, height: 18, "background-color": css("--person") } },
      { selector: "node[kind = 'company']", style: { shape: "round-rectangle", "background-color": css("--company") } },
      { selector: "node[?hl]", style: { "border-width": 3, "border-color": css("--accent"), width: 26, height: 26 } },
      { selector: "edge", style: { label: "data(label)", "font-size": 9, color: css("--muted"), width: 1.5,
        "line-color": css("--edge"), "target-arrow-color": css("--edge"), "target-arrow-shape": "triangle",
        "curve-style": "bezier", "text-rotation": "autorotate" } },
      { selector: "edge[until]", style: { "line-style": "dashed", opacity: 0.6 } },
    ],
  }).on("tap", "node", (e) => { location.href = "/e/" + encodeURIComponent(e.target.id()); });
}

const box = document.getElementById("graph");
const pathData = document.getElementById("path-data");

if (box && pathData) {
  addEventListener("load", () => draw(box, JSON.parse(pathData.textContent)));  // контейнерът трябва да има размер
} else if (box) {
  const date = document.getElementById("date"), depth = document.getElementById("depth");
  const load = async () => {
    const qs = new URLSearchParams({ depth: depth.value, date: date.value });
    const res = await fetch(`/api/graph/${encodeURIComponent(box.dataset.id)}?${qs}`);
    if (!res.ok) { box.textContent = "Грешка при зареждане на графа."; return; }
    draw(box, (await res.json()).elements);
  };
  date.addEventListener("change", load);
  depth.addEventListener("change", load);
  load();
}

const hits = document.getElementById("hits");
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
        o.label = `${r.name} (${r.kind === "company" ? "фирма" : "лице"})`;
        return o;
      }));
    }, 250);
  }));
}
