const page = document.documentElement;

// Thai unless the browser is set up without it, or the visitor chose otherwise.
const titles = { th: "Dimenshare: หน้าจอ iPad ขึ้นบนคอม", en: "Dimenshare: your iPad's screen on your PC" };
function setLanguage(language) {
  page.lang = language;
  document.title = titles[language];
}
let saved = null;
try { saved = localStorage.getItem("language"); } catch {}
setLanguage(saved in titles ? saved : navigator.languages.some((l) => l.startsWith("th")) ? "th" : "en");
document.querySelector(".language").addEventListener("click", () => {
  setLanguage(page.lang === "th" ? "en" : "th");
  try { localStorage.setItem("language", page.lang); } catch {}
});

if (!navigator.userAgent.includes("Windows")) page.classList.add("not-windows");

// Every stroke is kept in fractions of the screen and drawn on both canvases.
const tablet = document.getElementById("tablet");
const screens = [tablet, document.getElementById("pc")];
const colours = ["#FAFAFA", "#8B5CF6", "#FBBF24"];
const strokes = [];

function draw() {
  for (const canvas of screens) {
    const scale = canvas.clientWidth * devicePixelRatio;
    const height = canvas.clientHeight * devicePixelRatio;
    if (canvas.width !== Math.round(scale) || canvas.height !== Math.round(height)) {
      canvas.width = Math.round(scale);
      canvas.height = Math.round(height);
    }
    const pen = canvas.getContext("2d");
    pen.clearRect(0, 0, canvas.width, canvas.height);
    pen.lineCap = pen.lineJoin = "round";
    pen.lineWidth = scale * 0.035;
    for (const { colour, points } of strokes) {
      pen.strokeStyle = colour;
      pen.beginPath();
      // The tiny step makes a single point visible as a dot.
      pen.moveTo(points[0][0] * scale - 0.1, points[0][1] * scale);
      for (const [x, y] of points) pen.lineTo(x * scale, y * scale);
      pen.stroke();
    }
  }
}

function start(colour, point) {
  strokes.push({ colour, points: [point] });
  if (strokes.length > 60) strokes.shift();
}

// Once, on arrival: a small house draws itself, to show what the screens do.
const example = [
  [colours[0], [[0.24, 0.55], [0.24, 0.87], [0.76, 0.87], [0.76, 0.55]]],
  [colours[1], [[0.15, 0.61], [0.5, 0.31], [0.85, 0.61]]],
  [colours[2], Array.from({ length: 25 }, (_, i) => [0.78 + 0.08 * Math.cos(i / 3.8), 0.19 + 0.08 * Math.sin(i / 3.8)])],
];
const steps = example.flatMap(([colour, corners]) => {
  const points = corners.slice(1).flatMap((to, i) => {
    const from = corners[i];
    const count = Math.max(1, Math.round(Math.hypot(to[0] - from[0], to[1] - from[1]) / 0.025));
    return Array.from({ length: count }, (_, k) => from.map((v, axis) => v + ((to[axis] - v) * (k + 1)) / count));
  });
  return [() => start(colour, corners[0]), ...points.map((p) => () => strokes.at(-1).points.push(p))];
});
let showing = true;
const total = steps.length;
function show(now, began = now) {
  if (!showing || !steps.length) return;
  const due = Math.min(1, (now - began) / 1600) * total;
  while (total - steps.length < due) steps.shift()();
  draw();
  requestAnimationFrame((later) => show(later, began));
}
draw();
if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
  for (const step of steps) step();
  draw();
} else {
  // The screens may be below what is visible at first, so wait until they are seen.
  const seen = new IntersectionObserver((entries) => {
    if (!entries.some((entry) => entry.isIntersecting)) return;
    seen.disconnect();
    setTimeout(() => requestAnimationFrame((now) => show(now)), 300);
  }, { threshold: 0.6 });
  seen.observe(tablet);
}

const place = (event) => {
  const box = tablet.getBoundingClientRect();
  return [(event.clientX - box.left) / box.width, (event.clientY - box.top) / box.width];
};
let next = 0;
tablet.addEventListener("pointerdown", (event) => {
  if (showing) {
    showing = false;
    strokes.length = 0; // The visitor starts with an empty screen.
    page.classList.add("drawn");
  }
  tablet.setPointerCapture(event.pointerId);
  start(colours[next++ % colours.length], place(event));
  draw();
});
tablet.addEventListener("pointermove", (event) => {
  if (!tablet.hasPointerCapture(event.pointerId)) return;
  for (const e of event.getCoalescedEvents?.() ?? [event]) strokes.at(-1).points.push(place(e));
  draw();
});
addEventListener("resize", draw);
