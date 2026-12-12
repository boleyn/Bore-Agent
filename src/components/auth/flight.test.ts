import { describe, expect, it } from "bun:test";
import { duration, flight, score, step } from "./flight";

describe("Bore flight", () => {
  function setup() {
    const f = flight();
    f.x = 270;
    f.next = 1000;
    const hit = (rock: boolean) => {
      f.bodies.push({ x: f.x, y: f.y, rock, r: 20, seed: 1 });
      step(f, 0.01, 1000, false, 0.27);
    };
    return { f, hit };
  }

  it("charges one shield per five stars and absorbs a collision", () => {
    const { f, hit } = setup();
    for (let i = 0; i < 5; i++) hit(false);
    expect(score(f)).toBe(250);
    expect(f.shield).toBe(true);
    hit(true);
    expect(f.shield).toBe(false);
    expect(f.hull).toBe(3);
    expect(f.charge).toBe(0);
  });

  it("does not take damage twice when two rocks overlap", () => {
    const { f, hit } = setup();
    hit(true);
    hit(true);
    expect(f.hull).toBe(2);
  });

  it("lets the pilot climb and steer, and ends an unattended flight", () => {
    const { f } = setup();
    step(f, 0.01, 1000, true, 0.7);
    expect(f.x).toBeGreaterThan(270);
    expect(f.vy).toBeLessThan(-135);
    for (let i = 0; i < 1200; i++) step(f, 0.01, 1000, false, 0.27);
    expect(f.hull).toBe(0);
    const end = f.time;
    step(f, 0.01, 1000, true, 0.27);
    expect(f.time).toBe(end);
  });

  it("stops the clock and awards the finish bonus once", () => {
    const { f } = setup();
    f.time = duration - 0.005;
    step(f, 0.01, 1000, false, 0.27);
    step(f, 0.01, 1000, false, 0.27);
    expect(f.time).toBe(duration);
    expect(score(f)).toBe(900);
  });
});
