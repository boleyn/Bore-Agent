// World units are independent of screen resolution. A run crosses three asteroid belts.
export const duration = 60;
export const height = 720;
export type Body = {
  x: number;
  y: number;
  r: number;
  rock: boolean;
  seed: number;
};
export type Spark = {
  x: number;
  y: number;
  vx: number;
  vy: number;
  age: number;
  color: string;
};
export function flight() {
  return {
    time: 0,
    x: 0,
    y: 360,
    vy: -135,
    hull: 3,
    stars: 0,
    charge: 0,
    shield: false,
    immune: 0,
    wave: 0,
    next: 0,
    lane: 360,
    bodies: [] as Body[],
    sparks: [] as Spark[],
  };
}
export type Flight = ReturnType<typeof flight>;
export const score = (f: Flight) =>
  Math.floor(f.time * 10) + f.stars * 50 + (f.time >= duration ? 300 : 0);
export const clamp = (n: number, lo: number, hi: number) =>
  Math.min(hi, Math.max(lo, n));

function spawn(f: Flight, width: number) {
  const wave = f.wave++;
  const gap = 153 - f.time * 0.84;
  f.lane = clamp(f.lane + (Math.random() - 0.5) * 255, 190, 555);
  const x = width + 62;
  function add(rock: boolean, x: number, y: number, r: number) {
    f.bodies.push({ x, y, r, rock, seed: Math.random() * 100 });
  }
  for (let i = -1; i <= 1; i++)
    add(false, x + i * 68, f.lane + Math.sin(wave + i * 0.55) * 21, 16);
  const side = wave % 2 ? 1 : -1;
  if (wave > 0) add(true, x, f.lane + side * gap, 40 + Math.random() * 16);
  if (wave >= 4)
    add(true, x + 32, f.lane - side * gap, 36 + Math.random() * 14);
  if (f.time > 30) add(true, x - 30, f.lane + side * (gap + 100), 49);
}

export function sparks(
  f: Flight,
  x: number,
  y: number,
  color: string,
  n: number,
) {
  for (let i = 0; i < n; i++) {
    const a = Math.random() * Math.PI * 2,
      v = 50 + Math.random() * 180;
    f.sparks.push({
      x,
      y,
      vx: Math.cos(a) * v - 60,
      vy: Math.sin(a) * v,
      age: 0,
      color,
    });
  }
}

export function step(
  f: Flight,
  dt: number,
  width: number,
  thrust: boolean,
  steer: number,
) {
  if (!f.hull || f.time >= duration) return;
  f.time = Math.min(duration, f.time + dt);
  f.immune = Math.max(0, f.immune - dt);
  f.vy = clamp(f.vy + dt * (thrust ? -1020 : 740), -355, 355);
  f.y += f.vy * dt;
  const top = 88,
    bottom = height - 46;
  if (f.y < top || f.y > bottom) {
    if (!f.immune && Math.abs(f.vy) > 200) {
      if (!f.shield) f.hull--;
      f.shield = false;
      f.immune = 1.6;
      sparks(f, f.x, f.y, "#ff9265", 20);
    }
    f.y = clamp(f.y, top, bottom);
    f.vy = f.y === top ? 320 : -320;
  }
  f.x += (width * steer - f.x) * Math.min(1, dt * 4);
  const speed = clamp(width * 0.33, 174, 355) * (1 + f.time * 0.011);
  f.next -= dt * speed;
  if (f.next <= 0) {
    spawn(f, width);
    f.next = clamp(width * 0.48, 295, 540);
  }
  for (const b of f.bodies) {
    b.x -= dt * speed;
    if (Math.hypot(b.x - f.x, b.y - f.y) > b.r + (b.rock ? 21 : 31)) continue;
    if (!b.rock) {
      f.stars++;
      if (!f.shield && ++f.charge === 5) {
        f.shield = true;
        f.charge = 0;
      }
      sparks(f, b.x, b.y, "#ffe494", 12);
    } else {
      if (f.immune > 0) continue;
      if (!f.shield) f.hull--;
      sparks(f, b.x, b.y, f.shield ? "#86f8ff" : "#ff9265", 28);
      f.shield = false;
      f.immune = 1.6;
      f.vy = f.y > b.y ? 190 : -190;
    }
    b.x = -200;
  }
  f.bodies = f.bodies.filter((b) => b.x > -80);
  for (const p of f.sparks) {
    p.age += dt;
    p.x += p.vx * dt;
    p.y += p.vy * dt;
  }
  f.sparks = f.sparks.filter((p) => p.age < 0.55);
}
