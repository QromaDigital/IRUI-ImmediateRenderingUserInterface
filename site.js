const select = selector => document.querySelector(selector);
const statusMessage = select("[role=status]");
const manualCopy = select("#manual-copy");
const manualCopyText = select("#manual-copy-text");
let timer;
async function handleCopy(event) {
  const {copy, source} = event.currentTarget.dataset;
  const text = copy || document.getElementById(source).textContent;
  try {
    await navigator.clipboard.writeText(text);
    statusMessage.textContent = "Copied!";
    clearTimeout(timer);
    timer = setTimeout(() => statusMessage.textContent = "", 1800);
  } catch {
    manualCopyText.value = text;
    manualCopy.showModal();
    manualCopyText.select();
  }
}
document.querySelectorAll("[data-copy],[data-source]").forEach(button => button.addEventListener("click", handleCopy));

const canvas = select(".meadow");
const context = canvas.getContext("2d");
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
const terrain = document.createElement("canvas");
const ground = terrain.getContext("2d");
const petals = ["#fffdf4", "#ffd737", "#ff9acc", "#c09aff"];
let plants = [];
let animation;
let isVisible = true;

function buildLandscape() {
  const scale = Math.max(3, Math.round(canvas.clientWidth / 400));
  const width = canvas.width = terrain.width = Math.round(canvas.clientWidth / scale);
  const height = canvas.height = terrain.height = Math.round(canvas.clientHeight / scale);
  let seed = 345;
  function random() {
    seed = (seed * 16807) % 2147483647;
    return seed / 2147483647;
  }
  plants = [];
  const depth = Math.min(height * .24, 65);
  const layers = ["#53afc2", "#328f9c", "#4fae72", "#91cd40", "#60b636", "#318d40"];
  layers.forEach((color, layer) => {
    for (let x = 0; x < width; x++) {
      const wave = Math.sin(x / 21 + layer * 2) + .5 * Math.sin(x / 9 + layer);
      const y = Math.floor(height - depth * (1 - layer * .145 + wave * .095) + random());
      ground.fillStyle = color;
      ground.fillRect(x, y, 1, height - y);
      ground.fillStyle = "#ffffff30";
      ground.fillRect(x, y, 1, 1 + Math.floor(random() * 3));
      if (layer >= 3) {
        for (let i = 0; i < 5; i++) {
          ground.fillStyle = random() < .5 ? "#d4ef5555" : "#166c4433";
          ground.fillRect(x, y + Math.floor(random() * 14), 3, 1);
        }
      }
    }
  });
  for (let row = 0; row < 3; row++) {
    for (let x = 0; x < width; x++) {
      const flower = random() < (row === 0 ? .055 : .085);
      plants.push({
        x, y: height - Math.floor((2 - row) * depth * .103 + random() * 3),
        length: Math.floor(random() * 5 + (flower ? 5 + row * 2 : 2)),
        stem: ["#216e3b", "#398b32", "#75bc29", "#155942"][Math.floor(random() * 4)],
        bloom: flower && petals[Math.floor(random() * petals.length)],
        phase: random() * 1.6, row
      });
    }
  }
  restart();
}

function draw(time) {
  const {width, height} = canvas;
  context.clearRect(0, 0, width, height);
  context.drawImage(terrain, 0, 0);
  for (let i = 0; i < 4; i++) {
    const x = Math.floor((i * width / 3 + time * (1 + i / 4)) % (width + 60)) - 30;
    const y = Math.floor(height * (.3 + i * .12));
    if (x > width * .26 && x < width * .74) continue;
    for (let j = -20; j <= 20; j++) {
      const size = Math.round(2 + (1 - Math.abs(j / 20)) * (8 + 3 * Math.cos(j / 2)));
      context.fillStyle = "#ffffffd9";
      context.fillRect(x + j, y - size, 1, size);
      context.fillStyle = "#d7f5ff";
      context.fillRect(x + j, y, 1, 2);
    }
  }
  for (const plant of plants) {
    const {x, y, length, stem, bloom, phase, row} = plant;
    const wind = .23 * Math.sin(time * 2.2 - x / 15 + phase) + .09 * Math.sin(time * 4 + phase);
    context.fillStyle = stem;
    let tip = x;
    for (let i = 0; i <= length; i++) {
      tip = x + Math.round(wind * i * i / length);
      context.fillRect(tip, y - i, 1, 1);
      if (i === 4 && bloom) context.fillRect(tip - 2, y - i, 3, 1);
    }
    if (bloom) {
      const radius = row === 2 ? 2 : 1;
      const top = y - length;
      context.fillStyle = bloom;
      context.fillRect(tip - radius, top, radius * 2 + 1, 1);
      context.fillRect(tip, top - radius, 1, radius * 2 + 1);
      if (radius === 2) context.fillRect(tip - 1, top - 1, 3, 3);
      context.fillStyle = "#ff9622";
      context.fillRect(tip, top, 1, 1);
    }
  }
}
function restart() {
  clearInterval(animation);
  if (!isVisible || document.hidden) return;
  draw(0);
  if (!reducedMotion.matches) {
    animation = setInterval(() => draw(performance.now() / 1000), 100);
  }
}
new ResizeObserver(buildLandscape).observe(canvas);
new IntersectionObserver(([entry]) => {
  isVisible = entry.isIntersecting;
  restart();
}).observe(canvas);
reducedMotion.addEventListener("change", restart);
document.addEventListener("visibilitychange", restart);
