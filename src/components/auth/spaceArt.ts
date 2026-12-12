import { type Flight, height, clamp } from "./flight";

type C = CanvasRenderingContext2D;
const tau = Math.PI * 2;
function oval(
  c: C,
  x: number,
  y: number,
  r: number,
  h: number,
  color: string | CanvasGradient,
) {
  c.beginPath();
  c.ellipse(x, y, r, h, 0, 0, tau);
  c.fillStyle = color;
  c.fill();
}
function glow(c: C, x: number, y: number, r: number, rgb: string, a: number) {
  const g = c.createRadialGradient(x, y, 0, x, y, r);
  g.addColorStop(0, "rgba(" + rgb + "," + a + ")");
  g.addColorStop(1, "rgba(" + rgb + ",0)");
  oval(c, x, y, r, r, g);
}
function sphere(c: C, x: number, y: number, r: number, colors: string[]) {
  const g = c.createRadialGradient(
    x + r * 0.37,
    y - r * 0.66,
    0,
    x,
    y,
    r * 1.04,
  );
  colors.forEach((color, i) => g.addColorStop(i / (colors.length - 1), color));
  oval(c, x, y, r, r, g);
}
function star(c: C, x: number, y: number, r: number, color: string) {
  c.save();
  c.translate(x, y);
  c.fillStyle = color;
  c.beginPath();
  for (let i = 0; i < 4; i++) {
    c.moveTo(0, 0);
    c.lineTo(r, 0);
    c.quadraticCurveTo(r * 0.12, r * 0.12, 0, r);
    c.closePath();
    c.rotate(tau / 4);
  }
  c.fill();
  c.restore();
}

// Paint atmospheric scattering, dust clouds and the ring system once per resize.
export function sky(w: number, h: number, mobile: boolean) {
  const buffer = document.createElement("canvas");
  const ratio = Math.min(1.5, devicePixelRatio, 2400 / w);
  buffer.width = Math.ceil(w * ratio);
  buffer.height = Math.ceil(h * ratio);
  const c = buffer.getContext("2d")!;
  c.scale(ratio, ratio);
  let seed = 153;
  const rand = () =>
    (seed = (Math.imul(1664525, seed) + 1013904223) >>> 0) / 4294967296;
  const bg = c.createLinearGradient(0, 0, w * 0.45, h);
  ["#050a1c", "#101b3c", "#253d75", "#557ec3"].forEach((s, i) =>
    bg.addColorStop(i / 3, s),
  );
  c.fillStyle = bg;
  c.fillRect(0, 0, w, h);
  glow(c, w * 0.46, h * 0.55, w * 0.43, "95,85,194", 0.35);
  const size = Math.min(w, h);
  c.globalCompositeOperation = "lighter";
  for (let i = 0; i < 460; i++) {
    const x = rand() * w,
      y =
        h *
        (0.84 -
          (0.81 * x) / w +
          0.1 * Math.sin((7 * x) / w) +
          (rand() + rand() - 1) * 0.42);
    glow(
      c,
      x,
      y,
      size * (0.015 + rand() * 0.136),
      i % 2 ? "76,114,195" : "129,110,199",
      rand() * 0.055,
    );
  }
  for (let i = 0; i < (w * h) / 510; i++) {
    const x = rand() * w,
      y = rand() * h,
      r = 0.28 + rand() ** 6 * 1.24;
    c.globalAlpha = 0.18 + rand() * 0.7;
    oval(c, x, y, r, r, "#e0eeff");
    if (r > 1.42) {
      glow(c, x, y, 10, "132,186,255", 0.45);
      star(c, x, y, 4, "#d2eaff");
    }
  }
  c.globalAlpha = 1;
  c.globalCompositeOperation = "source-over";
  c.save();
  c.translate(w * (mobile ? 0.81 : 0.486), h * (mobile ? 0.14 : 0.196));
  c.rotate(-0.32);
  const r = size * (mobile ? 0.056 : 0.054);
  const rings = (front: boolean) => {
    for (let i = 0; i < 65; i++) {
      const a = 1.28 + i * 0.017;
      if (i > 42 && i < 48) continue;
      c.strokeStyle = "rgba(255,223,189," + (0.14 + rand() * 0.46) + ")";
      c.lineWidth = r * 0.021;
      c.beginPath();
      c.ellipse(
        0,
        0,
        r * a,
        r * a * 0.214,
        0,
        front ? 0 : Math.PI,
        front ? Math.PI : tau,
      );
      c.stroke();
    }
  };
  rings(false);
  sphere(c, 0, 0, r, ["#fff6d8", "#efb987", "#986a78", "#453b63", "#292b50"]);
  c.save();
  c.clip();
  for (let i = 0; i < 90; i++) {
    c.strokeStyle = "rgba(255,242,219," + rand() * 0.15 + ")";
    c.beginPath();
    c.ellipse(0, (rand() - 0.76) * 2 * r, r * 1.7, r * 0.32, 0, 0, Math.PI);
    c.stroke();
  }
  c.restore();
  rings(true);
  c.restore();
  // Blue limb seen from low orbit.
  const R = Math.max(w * 1.23, h * 0.92),
    cx = w * 0.69,
    cy = h * 0.838 + R;
  const edge = c.createRadialGradient(cx, cy, R * 0.74, cx, cy, R + h * 0.19);
  const stop = (d: number, s: string) =>
    edge.addColorStop((R * 0.26 + d * h) / (R * 0.26 + h * 0.19), s);
  edge.addColorStop(0, "#030b20");
  stop(-0.13, "#081739");
  stop(-0.055, "#164886");
  stop(-0.011, "#539fea");
  stop(-0.002, "#b6eaff");
  stop(0, "#e0faff");
  stop(0.005, "#8bc9ff");
  stop(0.026, "#518efd77");
  stop(0.19, "#2247ff00");
  c.fillStyle = edge;
  c.fillRect(0, 0, w, h);
  for (let i = 0; i < w * 6; i++) {
    const x = rand() * w,
      d = rand() ** 2 * h * 0.18,
      y = cy - Math.sqrt(R * R - (x - cx) ** 2) + d;
    c.save();
    c.translate(x, y);
    c.rotate(Math.asin((x - cx) / R));
    c.globalAlpha = 0.015 + rand() * 0.055;
    oval(c, 0, 0, rand() * 37, rand() * 2.5, "#b6d9ff");
    c.restore();
  }
  glow(
    c,
    w * 0.5,
    cy - Math.sqrt(R * R - (w * 0.19) ** 2),
    size * 0.16,
    "143,215,255",
    0.46,
  );
  return buffer;
}

function jet(c: C, t: number, power: number) {
  c.save();
  c.rotate(0.53);
  const length = 45 + power * 58 + Math.sin(t * 43) * 6;
  glow(c, 0, 42, 68, "255,150,64", 0.65);
  for (let i = 0; i < 3; i++) {
    c.fillStyle = ["#ff6d37", "#ffbd4a", "#fffbdc"][i];
    const r = 17 - i * 4;
    c.beginPath();
    c.moveTo(-r, 12);
    c.quadraticCurveTo(-r, 40, Math.sin(t * 30) * 4, length * (1 - i * 0.21));
    c.quadraticCurveTo(r, 40, r, 12);
    c.fill();
  }
  const metal = c.createLinearGradient(-22, 0, 22, 0);
  ["#394578", "#eefaff", "#98addb", "#394577"].forEach((s, i) =>
    metal.addColorStop(i / 3, s),
  );
  for (const [x, y, w, h, r] of [
    [-17, -8, 34, 26, 5],
    [-22, -65, 44, 68, 20],
  ]) {
    c.beginPath();
    c.roundRect(x, y, w, h, r);
    c.fillStyle = metal;
    c.fill();
  }
  c.fillStyle = "#f5934a";
  c.fillRect(-21, -21, 42, 8);
  c.restore();
}

// Local coordinates keep the expressive pose identical at both preview and play scales.
export function bore(
  c: C,
  x: number,
  y: number,
  k: number,
  t: number,
  angle: number,
  power: number,
  lookX: number,
  lookY: number,
) {
  c.save();
  c.translate(x, y);
  c.scale(k, k);
  c.rotate(angle);
  glow(c, 0, 0, 202, "129,183,255", 0.32);
  c.save();
  c.translate(-40, 87);
  jet(c, t, power);
  c.restore();
  c.save();
  c.translate(-95, 32);
  jet(c, t + 0.14, power);
  c.restore();
  const shell = ["#f1f5ff", "#bbbfff", "#8789e5", "#5856ae", "#909cfc"];
  const ax = 21 + Math.sin(t * 4) * 6;
  c.strokeStyle = "#383466";
  c.lineWidth = 10;
  c.lineCap = "round";
  c.beginPath();
  c.moveTo(-6, -77);
  c.quadraticCurveTo(-12, -123, ax, -132);
  c.stroke();
  glow(c, ax, -132, 40, "255,164,72", 0.48);
  sphere(c, ax, -132, 16, ["#fff4ad", "#ffac51", "#e65d26"]);
  for (const dir of [-1, 1]) {
    c.save();
    c.translate(dir * 37, 78);
    c.rotate(0.56 + dir * 0.22 + Math.sin(t * 5) * 0.14);
    c.scale(0.69, 1);
    sphere(c, 0, 0, 31, shell);
    c.restore();
  }
  c.save();
  c.translate(-92, 15);
  c.rotate(-1.18 + 0.15 * Math.sin(t * 5));
  c.scale(0.58, 1);
  sphere(c, 0, 0, 37, shell);
  c.restore();
  sphere(c, 0, 0, 100, shell);
  c.save();
  c.translate(94, 11);
  c.rotate(0.93 + 0.2 * Math.sin(t * 4));
  c.scale(0.58, 1);
  sphere(c, 0, 0, 37, shell);
  c.restore();
  c.save();
  c.translate(12, -10);
  c.scale(1, 0.704);
  sphere(c, 0, 0, 80, ["#424674", "#252345", "#101228", "#39375f"]);
  c.strokeStyle = "#dae3ff";
  c.lineWidth = 3;
  c.stroke();
  c.restore();
  for (const dir of [-1, 1]) {
    const ex = 12 + dir * 35;
    oval(c, ex, 9, 9, 3, "#ffaca987");
    c.save();
    c.translate(ex, -15);
    c.scale(1, 1 - 0.92 * Math.pow(Math.max(0, Math.cos(t * 1.94)), 190));
    oval(c, 0, 0, 15, 22, "#fff6dc");
    oval(c, lookX * 6, lookY * 9, 10, 12, "#242548");
    oval(c, lookX * 6 + 3, lookY * 9 - 5, 3.6, 3.6, "white");
    c.restore();
  }
  c.strokeStyle = "#fff6dc";
  c.lineWidth = 6;
  c.beginPath();
  c.moveTo(2, 2);
  c.quadraticCurveTo(12, 15, 22, 2);
  c.stroke();
  c.restore();
}

function token(c: C, x: number, y: number, r: number, t: number) {
  const radius = r * (1 + 0.07 * Math.sin(t * 4 + x * 0.013));
  glow(c, x, y, radius * 2.35, "255,180,53", 0.55);
  c.save();
  c.translate(x, y);
  c.rotate(Math.sin(t * 3) * 0.12);
  c.beginPath();
  for (let i = 0; i < 10; i++) {
    const a = (tau * i) / 10 - Math.PI / 2,
      length = radius * (i % 2 ? 0.52 : 1);
    c.lineTo(Math.cos(a) * length, Math.sin(a) * length);
  }
  c.closePath();
  c.lineJoin = "round";
  c.lineWidth = radius * 0.17;
  c.strokeStyle = "#fff1a0";
  c.stroke();
  const gold = c.createLinearGradient(0, -r, 0, r);
  gold.addColorStop(0, "#fffbc1");
  gold.addColorStop(0.5, "#ffd64e");
  gold.addColorStop(1, "#ff931e");
  c.fillStyle = gold;
  c.fill();
  c.restore();
}
export function ambient(c: C, w: number, h: number, t: number, speed: number) {
  for (let i = 1; i < 96; i++) {
    const s = 0.3 + (i % 9) / 10;
    const x = (((i * 371.1 - speed * s) % w) + w) % w,
      y = (i * 538.46) % h;
    c.globalAlpha = 0.58 + 0.35 * Math.sin(t * 2 + i);
    if (i % 9 === 0) star(c, x, y, 6, "#fffaf1");
    else oval(c, x, y, s * (speed > 1000 ? 3 : 1), s, "white");
  }
  c.globalAlpha = 1;
}
export function hero(
  c: C,
  x: number,
  y: number,
  k: number,
  t: number,
  mx: number,
  my: number,
) {
  c.save();
  c.translate(x, y);
  c.scale(k, k);
  c.rotate(-0.3);
  c.lineWidth = 1.6;
  c.strokeStyle = "#c9e6ff70";
  c.setLineDash([5, 9]);
  c.lineDashOffset = -t * 9;
  c.beginPath();
  c.ellipse(0, 0, 253, 93, 0, 0, tau);
  c.stroke();
  for (const a of [0.25, 1, 3.7]) {
    const phase = a + t * 0.09;
    token(c, Math.cos(phase) * 253, Math.sin(phase) * 93, 15, t);
  }
  c.restore();
  bore(
    c,
    x + mx * k * 12,
    y + k * (Math.sin(2.5 * t) * 9 + my * 7),
    k,
    t,
    0.14 + Math.sin(t * 2) * 0.05,
    0.43,
    mx,
    my,
  );
}
export function paintFlight(c: C, f: Flight, w: number, thrust: boolean) {
  const t = f.time;
  c.save();
  c.fillStyle = "#01082740";
  c.fillRect(0, 0, w, height);
  const top = f.y < 360;
  const distance = top ? f.y - 88 : height - 46 - f.y;
  if (distance < 115) {
    const y = top ? 60 : height - 14;
    const warning = c.createLinearGradient(0, y, 0, y + (top ? 80 : -80));
    warning.addColorStop(0, "#ff7345");
    warning.addColorStop(1, "#ff734500");
    c.globalAlpha = 0.68 * (1 - distance / 115);
    c.fillStyle = warning;
    c.fillRect(0, 0, w, height);
    c.globalAlpha = 1;
  }
  for (const b of f.bodies) {
    if (!b.rock) {
      token(c, b.x, b.y, b.r, t);
      continue;
    }
    c.save();
    c.translate(b.x, b.y);
    c.rotate(b.seed + t * 0.55);
    c.beginPath();
    for (let j = 0; j < 12; j++) {
      const a = (j * tau) / 12,
        r = b.r * (0.97 + 0.1 * Math.sin(j * 76 + b.seed));
      c.lineTo(Math.cos(a) * r, Math.sin(a) * r);
    }
    c.closePath();
    c.strokeStyle = "#dcab99";
    c.lineWidth = 2;
    c.stroke();
    c.clip();
    sphere(c, 0, 0, b.r * 1.15, [
      "#edd1ba",
      "#a58989",
      "#69596b",
      "#413955",
      "#211e37",
    ]);
    for (let i = 0; i < 7; i++) {
      const a = i * 2.4,
        d = b.r * Math.sqrt(i / 8),
        x = d * Math.cos(a),
        y = d * Math.sin(a),
        r = b.r * (0.105 + 0.12 * Math.cos(i) ** 2);
      oval(c, x, y + 2, r, r, "#ffe8c144");
      oval(c, x, y, r, r, "#30203579");
    }
    c.restore();
  }
  if (f.shield || f.immune > 0) {
    c.strokeStyle = f.shield || t < 3 ? "#99feff" : "#ffb093";
    c.lineWidth = 3;
    oval(c, f.x, f.y, 43, 43, "#89caff27");
    c.stroke();
  }
  for (const p of f.sparks) {
    c.globalAlpha = clamp(1 - p.age / 0.55, 0, 1);
    oval(c, p.x, p.y, 3, 3, p.color);
  }
  c.globalAlpha = f.immune > 0 && t >= 3 ? 0.72 + 0.26 * Math.cos(t * 10) : 1;
  bore(
    c,
    f.x,
    f.y,
    0.298,
    t,
    clamp(f.vy * 0.00083, -0.35, 0.34),
    thrust ? 1 : 0,
    0.9,
    f.vy / 370,
  );
  c.restore();
}
