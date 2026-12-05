/**
 * Three.js 场景渲染：把 AI 输出的 JSON 场景规格变成可旋转缩放的 3D 画布。
 *
 * 用规格而不是任意脚本：不执行模型生成的 JS，CSP 下也不需要外链。
 * 规格：
 * {
 *   "background": "#0b1020",
 *   "camera": {"position": [3, 2, 4], "fov": 50},
 *   "autoRotate": true,
 *   "objects": [
 *     {"type":"box","size":[1,1,1],"position":[0,0.5,0],"color":"#4f8cff"}
 *   ],
 *   "lights": [{"type":"ambient","intensity":0.6},
 *              {"type":"directional","position":[3,5,2],"intensity":1.2}]
 * }
 * type 支持 box / sphere / torus / cylinder / cone / plane。
 */
import { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import BlockShell from "./BlockShell";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";

import { compileExpr } from "../../lib/mathExpr";

interface Vec3 { [index: number]: number }

interface SceneObject {
  type?: string;
  size?: number[];
  position?: number[];
  rotation?: number[];
  color?: string;
  metalness?: number;
  roughness?: number;
  /** 数学曲面：z = expr(x, y) */
  expr?: string;
  x?: number[];
  y?: number[];
  segments?: number;
  wireframe?: boolean;
  opacity?: number;
  /** 参数曲线：x / y / z 关于 t 的表达式（字符串） */
  t?: number[];
  curveX?: string;
  curveY?: string;
  curveZ?: string;
  z?: string;
}

interface SceneLight {
  type?: string;
  position?: number[];
  intensity?: number;
  color?: string;
}

interface SceneSpec {
  background?: string;
  camera?: { position?: number[]; fov?: number };
  autoRotate?: boolean;
  objects?: SceneObject[];
  lights?: SceneLight[];
  /** 显示坐标轴 / 地面网格（数学可视化常用） */
  axes?: boolean;
  grid?: boolean;
}

function vec(value: number[] | undefined, fallback: [number, number, number]): [number, number, number] {
  if (!Array.isArray(value) || value.length < 3) return fallback;
  return [Number(value[0]) || 0, Number(value[1]) || 0, Number(value[2]) || 0];
}

function buildGeometry(type: string, size: number[]): THREE.BufferGeometry {
  const [a = 1, b = 1, c = 1] = size.map(Number);
  switch (type) {
    case "sphere":
      return new THREE.SphereGeometry(a / 2, 48, 32);
    case "torus":
      return new THREE.TorusGeometry(a / 2, b / 4 || a / 8, 24, 96);
    case "cylinder":
      return new THREE.CylinderGeometry(a / 2, a / 2, b, 48);
    case "cone":
      return new THREE.ConeGeometry(a / 2, b, 48);
    case "plane":
      return new THREE.PlaneGeometry(a, b);
    default:
      return new THREE.BoxGeometry(a, b, c);
  }
}

/** 数学曲面：z = f(x, y)，采样成三角网格。 */
function buildSurface(item: SceneObject): THREE.BufferGeometry {
  const fn = compileExpr(item.expr ?? "0");
  const [x0, x1] = item.x ?? [-3, 3];
  const [y0, y1] = item.y ?? [-3, 3];
  const segments = Math.max(4, Math.min(120, Math.round(item.segments ?? 48)));
  const positions: number[] = [];
  const indices: number[] = [];
  for (let i = 0; i <= segments; i += 1) {
    const x = x0 + ((x1 - x0) * i) / segments;
    for (let j = 0; j <= segments; j += 1) {
      const y = y0 + ((y1 - y0) * j) / segments;
      const z = fn({ x, y });
      positions.push(x, Number.isFinite(z) ? z : 0, y);
    }
  }
  for (let i = 0; i < segments; i += 1) {
    for (let j = 0; j < segments; j += 1) {
      const a = i * (segments + 1) + j;
      const b = a + segments + 1;
      indices.push(a, b, a + 1, b, b + 1, a + 1);
    }
  }
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute("position", new THREE.Float32BufferAttribute(positions, 3));
  geometry.setIndex(indices);
  geometry.computeVertexNormals();
  return geometry;
}

/** 参数曲线：(x(t), y(t), z(t))。 */
function buildCurve(item: SceneObject): THREE.BufferGeometry {
  const [t0, t1] = item.t ?? [0, Math.PI * 2];
  const segments = Math.max(8, Math.min(600, Math.round(item.segments ?? 200)));
  const fx = compileExpr(item.curveX ?? "cos(t)");
  const fy = compileExpr(item.curveY ?? "sin(t)");
  const fz = compileExpr(item.curveZ ?? item.z ?? "0");
  const points: THREE.Vector3[] = [];
  for (let i = 0; i <= segments; i += 1) {
    const t = t0 + ((t1 - t0) * i) / segments;
    points.push(new THREE.Vector3(fx({ t }), fy({ t }), fz({ t })));
  }
  return new THREE.BufferGeometry().setFromPoints(points);
}

interface Props {
  code: string;
}

export default function ThreeScene({ code }: Props): React.JSX.Element {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const [error, setError] = useState("");
  const [spec, setSpec] = useState<SceneSpec | null>(null);

  useEffect(() => {
    try {
      const parsed = JSON.parse(code) as SceneSpec;
      if (typeof parsed !== "object" || parsed === null) throw new Error("场景规格必须是 JSON 对象");
      setSpec(parsed);
      setError("");
    } catch (err) {
      setSpec(null);
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [code]);

  useEffect(() => {
    const host = hostRef.current;
    if (host === null || spec === null) return;

    const scene = new THREE.Scene();
    scene.background = new THREE.Color(spec.background ?? "#0b1020");

    const width = host.clientWidth || 640;
    const height = 360;
    const camera = new THREE.PerspectiveCamera(spec.camera?.fov ?? 50, width / height, 0.1, 1000);
    camera.position.set(...vec(spec.camera?.position, [3, 2.4, 4]));

    const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: false });
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
    renderer.setSize(width, height);
    host.appendChild(renderer.domElement);

    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    controls.autoRotate = spec.autoRotate === true;
    controls.autoRotateSpeed = 1.2;

    const disposables: Array<{ dispose: () => void }> = [];
    for (const item of spec.objects ?? []) {
      const type = (item.type ?? "box").toLowerCase();
      if (type === "curve") {
        const geometry = buildCurve(item);
        const material = new THREE.LineBasicMaterial({
          color: new THREE.Color(item.color ?? "#f2c14e"),
        });
        const line = new THREE.Line(geometry, material);
        line.position.set(...vec(item.position, [0, 0, 0]));
        scene.add(line);
        disposables.push(geometry, material);
        continue;
      }
      if (type === "surface") {
        const geometry = buildSurface(item);
        const material = new THREE.MeshStandardMaterial({
          color: new THREE.Color(item.color ?? "#4f8cff"),
          metalness: item.metalness ?? 0.1,
          roughness: item.roughness ?? 0.7,
          wireframe: item.wireframe === true,
          transparent: (item.opacity ?? 1) < 1,
          opacity: item.opacity ?? 1,
          side: THREE.DoubleSide,
        });
        const mesh = new THREE.Mesh(geometry, material);
        mesh.position.set(...vec(item.position, [0, 0, 0]));
        scene.add(mesh);
        disposables.push(geometry, material);
        continue;
      }
      const geometry = buildGeometry(type, item.size ?? [1, 1, 1]);
      const material = new THREE.MeshStandardMaterial({
        color: new THREE.Color(item.color ?? "#4f8cff"),
        metalness: item.metalness ?? 0.25,
        roughness: item.roughness ?? 0.45,
      });
      const mesh = new THREE.Mesh(geometry, material);
      mesh.position.set(...vec(item.position, [0, 0, 0]));
      mesh.rotation.set(...(item.rotation as Vec3 as unknown as [number, number, number] ?? [0.3, 0.5, 0]));
      scene.add(mesh);
      disposables.push(geometry, material);
    }

    if (spec.axes === true) {
      const axes = new THREE.AxesHelper(2.4);
      scene.add(axes);
      disposables.push(axes);
    }
    if (spec.grid === true) {
      const grid = new THREE.GridHelper(8, 16, new THREE.Color("#3a4150"), new THREE.Color("#232833"));
      scene.add(grid);
      disposables.push(grid);
    }

    for (const light of spec.lights ?? []) {
      if (light.type === "ambient") {
        scene.add(new THREE.AmbientLight(light.color ?? "#ffffff", light.intensity ?? 0.6));
      } else {
        const directional = new THREE.DirectionalLight(
          light.color ?? "#ffffff",
          light.intensity ?? 1.2,
        );
        directional.position.set(...vec(light.position, [3, 5, 2]));
        scene.add(directional);
      }
    }
    if ((spec.lights ?? []).length === 0) {
      scene.add(new THREE.AmbientLight("#ffffff", 0.6));
      const key = new THREE.DirectionalLight("#ffffff", 1.2);
      key.position.set(3, 5, 2);
      scene.add(key);
    }

    let frame = 0;
    const tick = (): void => {
      frame = requestAnimationFrame(tick);
      controls.update();
      renderer.render(scene, camera);
    };
    tick();

    const onResize = (): void => {
      const nextWidth = host.clientWidth || width;
      camera.aspect = nextWidth / height;
      camera.updateProjectionMatrix();
      renderer.setSize(nextWidth, height);
    };
    window.addEventListener("resize", onResize);

    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("resize", onResize);
      controls.dispose();
      for (const item of disposables) item.dispose();
      renderer.dispose();
      if (renderer.domElement.parentElement === host) host.removeChild(renderer.domElement);
    };
  }, [spec]);

  if (error !== "") {
    return (
      <BlockShell tone="dark" label="Three.js · 规格错误">
        <div className="md-block__error">
          <p>Three.js 场景需要 JSON 规格（不是 JS 代码）：{error}</p>
          <pre>{code}</pre>
        </div>
      </BlockShell>
    );
  }

  return (
    <BlockShell
      tone="dark"
      label={
        <>
          Three.js
          <span className="md-block__label-dim">· 拖动旋转 · 滚轮缩放</span>
        </>
      }
    >
      <div ref={hostRef} className="three-card__canvas" />
    </BlockShell>
  );
}
