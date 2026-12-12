import { useEffect, useRef, useState } from "react";
import { Pause, Play, RotateCcw, Rocket, Shield, Star, X } from "lucide-react";
import { clamp, duration, flight, height, score, step } from "./flight";
import { ambient, hero, paintFlight, sky } from "./spaceArt";
import styles from "./BoreCompanion.module.css";

type Mode = "idle" | "play" | "pause" | "end";
const recordKey = "bore.flight.best";

export default function BoreCompanion() {
  const canvas = useRef<HTMLCanvasElement>(null);
  const launch = useRef<HTMLButtonElement>(null);
  const game = useRef(flight());
  const [mode, setMode] = useState<Mode>("idle");
  const [best, setBest] = useState(0);
  const [f, setHud] = useState(flight);
  const active = mode !== "idle";

  function start() {
    game.current = flight();
    game.current.immune = 3;
    setHud({ ...game.current });
    setMode("play");
  }
  function exit() {
    setMode("idle");
    requestAnimationFrame(() => launch.current?.focus({ preventScroll: true }));
  }

  useEffect(() => {
    const el = canvas.current!;
    const c = el.getContext("2d")!;
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
    const run = game.current;
    let w = 0,
      h = 0,
      world = 0,
      bg: HTMLCanvasElement;
    let mx = 0.4,
      my = -0.2,
      aim = 0.27,
      keyDir = 0,
      held = false,
      space = false;
    let frame = 0,
      prev = 0,
      clock = 0,
      updated = -1;
    const mobile = () => w <= 760;
    const paint = () => {
      c.drawImage(bg, 0, 0, w, h);
      ambient(c, w, h, clock, active ? run.time * 186 : clock * 6);
      if (!active) {
        const k = mobile()
          ? Math.min(w / 572, 0.55)
          : Math.min(w / 1080, h / 684, 1.52);
        hero(
          c,
          w * (mobile() ? 0.5 : 0.295),
          mobile() ? 147 : h * 0.438,
          k,
          clock,
          mx,
          my,
        );
      } else {
        c.save();
        c.scale(h / height, h / height);
        paintFlight(c, run, world, held || space);
        c.restore();
      }
    };
    function resize() {
      if (w === el.clientWidth && h === el.clientHeight) return;
      const old = world;
      w = el.clientWidth;
      h = el.clientHeight;
      if (!w || !h) return;
      world = (w * height) / h;
      if (old) {
        run.x *= world / old;
        for (const b of run.bodies) b.x *= world / old;
      }
      if (!run.x) run.x = 0.27 * world;
      const scale = Math.min(2, window.devicePixelRatio, 2700 / w);
      el.width = Math.round(w * scale);
      el.height = Math.round(h * scale);
      c.scale(scale, scale);
      bg = sky(w, h, !active && mobile());
      paint();
    }
    function tick(now: number) {
      if (mode === "idle" && now - prev < 33) {
        frame = requestAnimationFrame(tick);
        return;
      }
      let dt = prev ? Math.min(0.05, (now - prev) / 1000) : 0;
      prev = now;
      clock += dt;
      if (mode === "play") {
        if (keyDir) aim = clamp(aim + keyDir * dt * 0.55, 0.1, 0.83);
        while (dt > 0) {
          const slice = Math.min(dt, 1 / 100);
          step(run, slice, world, held || space, aim);
          dt -= slice;
        }
        if (!run.hull || run.time >= duration) {
          const points = score(run);
          let record = points;
          try {
            record = Math.max(
              points,
              Number(localStorage.getItem(recordKey)) || 0,
            );
            localStorage.setItem(recordKey, String(record));
          } catch {
            /* Storage is optional. */
          }
          setHud({ ...run });
          setBest(record);
          setMode("end");
          return;
        }
        if (run.time - updated > 0.07) {
          updated = run.time;
          setHud({ ...run });
        }
      }
      paint();
      frame = requestAnimationFrame(tick);
    }
    const move = (e: PointerEvent) => {
      if (!active) {
        mx = clamp((e.clientX / w - 0.295) * 3, -1, 1);
        my = clamp((e.clientY / h - 0.44) * 3, -1, 1);
      } else if (held) aim = clamp(e.clientX / w, 0.1, 0.83);
    };
    const down = (e: PointerEvent) => {
      if (mode !== "play" || !e.isPrimary || e.button !== 0) return;
      el.setPointerCapture(e.pointerId);
      held = true;
      if (run.vy > 0) run.vy *= 0.55;
    };
    const up = () => {
      held = false;
    };
    function key(e: KeyboardEvent) {
      if (!active) return;
      const pressed = e.type === "keydown";
      if (e.key === "Escape" && pressed) {
        exit();
        return;
      }
      if (e.code === "KeyP" && pressed && !e.repeat && mode !== "end") {
        setMode(mode === "play" ? "pause" : "play");
        return;
      }
      if (mode !== "play" || e.target instanceof HTMLButtonElement) return;
      if (e.code === "Space" || e.code === "ArrowUp") {
        e.preventDefault();
        space = pressed;
      }
      if (e.code === "ArrowLeft" || e.code === "ArrowRight") {
        e.preventDefault();
        keyDir = pressed ? (e.code === "ArrowLeft" ? -1 : 1) : 0;
      }
    }
    function pause() {
      if (mode === "play") setMode("pause");
    }
    if (mode === "play") el.focus({ preventScroll: true });
    const observer = new ResizeObserver(resize);
    observer.observe(el);
    resize();
    if ((mode === "idle" && !reduced.matches) || mode === "play")
      frame = requestAnimationFrame(tick);
    window.addEventListener("pointermove", move);
    el.addEventListener("pointerdown", down);
    el.addEventListener("lostpointercapture", up);
    window.addEventListener("keydown", key);
    window.addEventListener("keyup", key);
    window.addEventListener("blur", pause);
    document.addEventListener("visibilitychange", pause);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
      window.removeEventListener("pointermove", move);
      el.removeEventListener("pointerdown", down);
      el.removeEventListener("lostpointercapture", up);
      window.removeEventListener("keydown", key);
      window.removeEventListener("keyup", key);
      window.removeEventListener("blur", pause);
      document.removeEventListener("visibilitychange", pause);
    };
  }, [mode, active]);

  return (
    <div className={styles.stage} data-playing={active || undefined}>
      <canvas ref={canvas} tabIndex={-1} aria-label="伯仁星际飞行" />
      {!active ? (
        <div className={styles.intro}>
          <button
            className={styles.robot}
            aria-label="点击伯仁起飞"
            onClick={start}
          />
          <button className={styles.launch} ref={launch} onClick={start}>
            <Rocket size={20} /> 开始星际飞行
          </button>
          <p>按住上升 · 松开滑翔 · 收集星星</p>
        </div>
      ) : (
        <>
          <div className={styles.hud} inert={mode !== "play"}>
            <div className={styles.stats}>
              <Star size={18} fill="#ffdb75" color="#ffdb75" />
              {score(f)}
              <span aria-label={"剩余机体 " + f.hull}>
                {"♥".repeat(f.hull)}
              </span>
              <Shield
                size={17}
                color="#97eeff"
                fill={f.shield ? "#68dafa" : "none"}
              />
              {f.shield ? "就绪" : f.charge + "/5"}
            </div>
            <div className={styles.timer}>{Math.ceil(duration - f.time)}s</div>
            {mode === "play" && (
              <button aria-label="暂停飞行" onClick={() => setMode("pause")}>
                <Pause size={19} />
              </button>
            )}
            <button aria-label="返回登录" onClick={exit}>
              <X size={22} />
            </button>
          </div>
          {mode === "play" && f.time < 6 && (
            <p className={styles.tip}>
              {f.time < 3
                ? "按住屏幕或空格上升，松开下降"
                : "左右拖动，避开陨石和上下边界"}
            </p>
          )}
          {mode !== "play" && (
            <div className={styles.veil}>
              <div
                className={styles.dialog}
                role="dialog"
                aria-label="飞行控制"
              >
                <Rocket size={32} />
                <h2>
                  {mode === "pause"
                    ? "飞行暂停"
                    : f.hull
                      ? "星际穿越成功"
                      : "飞行结束"}
                </h2>
                <strong>{score(f)} 分</strong>
                <p>
                  采集 {f.stars} 颗星星 ·{" "}
                  {mode === "pause"
                    ? "每 5 颗充能一次护盾"
                    : "最佳 " + best + " 分"}
                </p>
                {mode === "pause" ? (
                  <button
                    className={styles.launch}
                    onClick={() => setMode("play")}
                  >
                    <Play size={18} />
                    继续飞行
                  </button>
                ) : (
                  <button className={styles.launch} onClick={start}>
                    <RotateCcw size={18} />
                    再飞一次
                  </button>
                )}
                <button className={styles.back} onClick={exit}>
                  返回登录
                </button>
              </div>
            </div>
          )}
        </>
      )}
    </div>
  );
}
