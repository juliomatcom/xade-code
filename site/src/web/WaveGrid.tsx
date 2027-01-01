import { useEffect, useRef } from "react";

const CELL = 44;
const STEP = 8;
const AMP = 7;
const WAVELEN = 260;
const SPEED = 0.0013;

/** Background grid whose lines ripple like a wave; static under reduced motion. */
export function WaveGrid() {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = ref.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    let w = 0;
    let h = 0;
    let dpr = 1;
    let raf = 0;
    const fit = () => {
      dpr = window.devicePixelRatio || 1;
      w = canvas.clientWidth;
      h = canvas.clientHeight;
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
    };
    const k = (Math.PI * 2) / WAVELEN;
    const draw = (now: number) => {
      const p = still ? 0 : now * SPEED;
      // Set every frame: a mobile browser that drops the canvas in the background resets it.
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);
      ctx.strokeStyle = "rgb(148 163 184 / 0.13)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      for (let y = 0; y <= h + CELL; y += CELL) {
        for (let x = 0; x <= w + STEP; x += STEP) {
          const yy = y + AMP * Math.sin(x * k + p + y * 0.012);
          if (x === 0) ctx.moveTo(x, yy);
          else ctx.lineTo(x, yy);
        }
      }
      for (let x = 0; x <= w + CELL; x += CELL) {
        for (let y = 0; y <= h + STEP; y += STEP) {
          const xx = x + AMP * Math.sin(y * k + p * 0.8 + x * 0.012);
          if (y === 0) ctx.moveTo(xx, y);
          else ctx.lineTo(xx, y);
        }
      }
      ctx.stroke();
      if (!still) raf = requestAnimationFrame(draw);
    };
    const start = () => {
      cancelAnimationFrame(raf);
      fit();
      raf = requestAnimationFrame(draw);
    };
    start();
    const ro = new ResizeObserver(start);
    ro.observe(canvas);
    // The static (reduced motion) grid has no next frame to repaint a restored canvas.
    canvas.addEventListener("contextrestored", start);
    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      canvas.removeEventListener("contextrestored", start);
    };
  }, []);
  return <canvas ref={ref} className="wave-grid" aria-hidden="true" />;
}
