import * as THREE from "three";

export interface WebGLController {
  setScrollState: (progress: number, servicesP: number, cloudP: number) => void;
  setActive: (active: boolean) => void;
  renderFrame: (timeSec: number) => void;
  dispose: () => void;
}


// ── GLSL Noise & Granular Letter Dissolve Shaders ──────────────────────────
const LETTER_VERTEX_SHADER = `
  varying vec2 vUv;
  uniform float uPointerX;
  void main() {
    vUv = uv;
    vec3 pos = position;
    pos.x += uPointerX * 0.08;
    gl_Position = projectionMatrix * modelViewMatrix * vec4(pos, 1.0);
  }
`;

const LETTER_FRAGMENT_SHADER = `
  precision highp float;
  varying vec2 vUv;
  uniform sampler2D uMap;
  uniform float uDissolve;
  uniform float uTime;
  uniform float uNoiseScale;
  uniform float uLetterIndex;
  uniform vec2 uPointer;

  float hash21(vec2 p) {
    p = fract(p * vec2(234.34, 435.345));
    p += dot(p, p + 34.23);
    return fract(p.x * p.y);
  }

  float noise2(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float a = hash21(i);
    float b = hash21(i + vec2(1.0, 0.0));
    float c = hash21(i + vec2(0.0, 1.0));
    float d = hash21(i + vec2(1.0, 1.0));
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
  }

  float fbm(vec2 p) {
    float v = 0.0;
    float a = 0.5;
    for (int i = 0; i < 4; i++) {
      v += a * noise2(p);
      p *= 2.04;
      a *= 0.5;
    }
    return v;
  }

  void main() {
    // Micro grain roughness on typography edge
    vec2 grainUv = vUv * vec2(140.0, 220.0);
    float microGrain = hash21(floor(grainUv) + uLetterIndex * 11.7);
    vec2 edgeJitter = vec2(microGrain - 0.5, hash21(grainUv * 1.3) - 0.5) * 0.0045;

    vec4 tex = texture2D(uMap, clamp(vUv + edgeJitter, 0.0, 1.0));
    if (tex.a < 0.04) discard;

    // Fine sand speck field + diagonal organic sweep
    float coarse = fbm(vUv * uNoiseScale + vec2(uLetterIndex * 1.37, uTime * 0.08));
    float fineSpeck = hash21(floor(vUv * vec2(180.0, 320.0)));
    float sweep = (vUv.x * 0.25 + (1.0 - vUv.y) * 0.55) + coarse * 0.45 + fineSpeck * 0.35;

    // Subtle pointer ripple locally disturbing the edge
    float distPtr = length(vUv - (uPointer * 0.5 + 0.5));
    float ptrImpulse = smoothstep(0.45, 0.0, distPtr) * 0.14 * uDissolve;

    float threshold = mix(-0.15, 1.48, clamp(uDissolve + ptrImpulse, 0.0, 1.0));
    float mask = smoothstep(threshold - 0.14, threshold + 0.04, sweep);

    // Granular sparkle along active erosion front
    float frontBand = smoothstep(threshold - 0.22, threshold, sweep) * (1.0 - mask);
    float speckKeep = step(0.62, fineSpeck) * frontBand;

    float finalAlpha = tex.a * max(mask, speckKeep * 0.85);
    if (finalAlpha < 0.03) discard;

    vec3 brightCream = vec3(1.0, 0.984, 0.935);
    vec3 ivoryColor = mix(tex.rgb, brightCream, 0.65) * (0.98 + microGrain * 0.05);
    vec3 warmSpark = vec3(1.0, 0.95, 0.82) * frontBand * 0.25;
    gl_FragColor = vec4(ivoryColor + warmSpark, finalAlpha);
  }
`;

const SAND_VERTEX_SHADER = `
  attribute vec3 aVelocity;
  attribute float aSeed;
  attribute float aLetter;
  uniform float uDissolve;
  uniform float uTime;
  uniform float uPixelRatio;
  varying float vAlpha;

  void main() {
    float delay = clamp(aSeed * 0.55 + aLetter * 0.06, 0.0, 0.72);
    float localP = smoothstep(delay, min(1.0, delay + 0.48), uDissolve);

    vec3 pos = position;
    float drift = localP * localP;
    pos.x += aVelocity.x * drift * 1.9 + sin(uTime * 1.2 + aSeed * 12.0) * 0.18 * localP;
    pos.y += aVelocity.y * drift * 2.8 + localP * 0.55;
    pos.z += aVelocity.z * drift * 1.5;

    vAlpha = smoothstep(0.02, 0.22, localP) * (1.0 - smoothstep(0.68, 1.0, localP));

    vec4 mvPosition = modelViewMatrix * vec4(pos, 1.0);
    gl_PointSize = mix(1.4, 3.2, aSeed) * uPixelRatio * (1.0 / max(1.0, -mvPosition.z * 0.18));
    gl_Position = projectionMatrix * mvPosition;
  }
`;

const SAND_FRAGMENT_SHADER = `
  precision mediump float;
  varying float vAlpha;
  void main() {
    float d = length(gl_PointCoord - vec2(0.5));
    if (d > 0.5 || vAlpha < 0.01) discard;
    float soft = smoothstep(0.5, 0.1, d);
    gl_FragColor = vec4(0.96, 0.91, 0.80, vAlpha * soft * 0.9);
  }
`;

function createLetterTexture(letter: string): { texture: THREE.CanvasTexture; canvas: HTMLCanvasElement } {
  const canvas = document.createElement("canvas");
  canvas.width = 512;
  canvas.height = 768;
  const ctx = canvas.getContext("2d");
  if (ctx) {
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    ctx.fillStyle = "#FFFDF6";
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.font = '400 590px "Anton", "Impact", "Arial Narrow", sans-serif';
    ctx.fillText(letter, canvas.width / 2, canvas.height / 2 + 24);
  }
  const texture = new THREE.CanvasTexture(canvas);
  texture.colorSpace = THREE.SRGBColorSpace;
  texture.needsUpdate = true;
  return { texture, canvas };
}

export function initWebGLStage(canvas: HTMLCanvasElement | null, reducedMotion: boolean): WebGLController | null {
  if (!canvas || reducedMotion) return null;

  // Probe WebGL availability before instantiating Three.js so software/headless
  // runners without a GPU skip gracefully without emitting console errors.
  let gl: WebGL2RenderingContext | WebGLRenderingContext | null = null;
  try {
    gl =
      (canvas.getContext("webgl2", {
        alpha: true,
        antialias: true,
        powerPreference: "high-performance",
      }) as WebGL2RenderingContext | null) ||
      (canvas.getContext("webgl", {
        alpha: true,
        antialias: true,
        powerPreference: "high-performance",
      }) as WebGLRenderingContext | null);
  } catch {
    return null;
  }
  if (!gl) return null;

  let renderer: THREE.WebGLRenderer;
  try {
    renderer = new THREE.WebGLRenderer({
      canvas,
      context: gl,
      alpha: true,
      antialias: true,
      powerPreference: "high-performance",
    });
  } catch {
    return null;
  }

  const isMobile = window.innerWidth < 768;
  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
  renderer.setSize(window.innerWidth, window.innerHeight, false);

  const scene = new THREE.Scene();
  const fogColor = new THREE.Color("#263549");
  const flareFogColor = new THREE.Color("#fff3dd");
  scene.fog = new THREE.FogExp2(fogColor.getHex(), 0.032);

  const camera = new THREE.PerspectiveCamera(44, window.innerWidth / window.innerHeight, 0.1, 160);
  camera.position.set(0, 1.8, 14);

  const hemiLight = new THREE.HemisphereLight("#4A698A", "#151a24", 1.35);
  scene.add(hemiLight);

  const sunLight = new THREE.DirectionalLight("#FFE2B0", 2.65);
  sunLight.position.set(2.5, 5.5, -14);
  scene.add(sunLight);

  const rimLight = new THREE.DirectionalLight("#698bb8", 0.85);
  rimLight.position.set(-8, 6, 8);
  scene.add(rimLight);

  const loader = new THREE.TextureLoader();
  const disposableTextures: THREE.Texture[] = [];
  const disposableGeos: THREE.BufferGeometry[] = [];
  const disposableMats: THREE.Material[] = [];

  const heightTex = loader.load("/assets/orbit-cinematic/terrain-heightmap.webp");
  heightTex.colorSpace = THREE.NoColorSpace;
  const albedoTex = loader.load("/assets/orbit-cinematic/terrain-albedo-texture.webp");
  albedoTex.colorSpace = THREE.SRGBColorSpace;
  disposableTextures.push(heightTex, albedoTex);

  // 3D Displaced Alpine Ridge Terrain for scroll-driven Services & Cloud flythrough
  const segs = isMobile ? 112 : 220;
  const terrainGeo = new THREE.PlaneGeometry(56, 56, segs, segs);
  terrainGeo.rotateX(-Math.PI / 2);
  const terrainMat = new THREE.MeshStandardMaterial({
    map: albedoTex,
    displacementMap: heightTex,
    displacementScale: 7.4,
    displacementBias: -1.2,
    roughness: 0.92,
    metalness: 0.04,
  });
  const terrainMesh = new THREE.Mesh(terrainGeo, terrainMat);
  terrainMesh.position.set(0, -11.5, -10);
  scene.add(terrainMesh);
  disposableGeos.push(terrainGeo);
  disposableMats.push(terrainMat);

  // High-altitude drifting stars & snow dust motes
  const starCount = isMobile ? 90 : 240;
  const starPositions = new Float32Array(starCount * 3);
  for (let i = 0; i < starCount; i++) {
    starPositions[i * 3] = (Math.random() - 0.5) * 32;
    starPositions[i * 3 + 1] = Math.random() * 14 - 1.5;
    starPositions[i * 3 + 2] = -6 - Math.random() * 18;
  }
  const starGeo = new THREE.BufferGeometry();
  starGeo.setAttribute("position", new THREE.BufferAttribute(starPositions, 3));
  const starMat = new THREE.PointsMaterial({
    color: "#f4ead5",
    size: isMobile ? 0.06 : 0.055,
    transparent: true,
    opacity: 0.55,
    depthWrite: false,
  });
  const starPoints = new THREE.Points(starGeo, starMat);
  scene.add(starPoints);
  disposableGeos.push(starGeo);
  disposableMats.push(starMat);

  // 5-Letter ORBIT Shader Planes (Granular Particle Dissolve + Per-Letter Scroll Stagger)
  const letters = ["O", "R", "B", "I", "T"];
  const letterGroup = new THREE.Group();
  letterGroup.position.set(0, 3.45, -2.5);
  scene.add(letterGroup);

  const letterMeshes: THREE.Mesh[] = [];
  const letterUniformsList: Array<Record<string, THREE.IUniform>> = [];
  const planeW = 3.75;
  const planeH = 6.15;
  const letterSpacing = 2.92;
  const startX = -((letters.length - 1) * letterSpacing) / 2;

  const sandPositions: number[] = [];
  const sandVelocities: number[] = [];
  const sandSeeds: number[] = [];
  const sandLetterIdx: number[] = [];

  letters.forEach((char, idx) => {
    const { texture, canvas: offCanvas } = createLetterTexture(char);
    disposableTextures.push(texture);

    const geo = new THREE.PlaneGeometry(planeW, planeH);
    const uniforms: Record<string, THREE.IUniform> = {
      uMap: { value: texture },
      uDissolve: { value: 0.0 },
      uTime: { value: 0.0 },
      uNoiseScale: { value: 18.0 },
      uLetterIndex: { value: idx },
      uPointer: { value: new THREE.Vector2(0, 0) },
      uPointerX: { value: 0.0 },
    };
    const mat = new THREE.ShaderMaterial({
      vertexShader: LETTER_VERTEX_SHADER,
      fragmentShader: LETTER_FRAGMENT_SHADER,
      uniforms,
      transparent: true,
      depthWrite: false,
    });
    const mesh = new THREE.Mesh(geo, mat);
    mesh.position.set(startX + idx * letterSpacing, 0, 0);
    letterGroup.add(mesh);
    letterMeshes.push(mesh);
    letterUniformsList.push(uniforms);
    disposableGeos.push(geo);
    disposableMats.push(mat);

    // Sample opaque glyph pixels to build synchronized GPU sand particle emitter
    const ctx = offCanvas.getContext("2d");
    if (ctx) {
      const imgData = ctx.getImageData(0, 0, offCanvas.width, offCanvas.height).data;
      const step = isMobile ? 18 : 11;
      for (let py = 0; py < offCanvas.height; py += step) {
        for (let px = 0; px < offCanvas.width; px += step) {
          const alpha = imgData[(py * offCanvas.width + px) * 4 + 3];
          if (alpha > 128 && Math.random() > 0.35) {
            const wx = startX + idx * letterSpacing + (px / offCanvas.width - 0.5) * planeW;
            const wy = (0.5 - py / offCanvas.height) * planeH;
            sandPositions.push(wx, wy, 0.05);
            sandVelocities.push(
              (Math.random() - 0.35) * 1.4,
              0.45 + Math.random() * 1.5,
              (Math.random() - 0.5) * 0.9,
            );
            sandSeeds.push(Math.random());
            sandLetterIdx.push(idx);
          }
        }
      }
    }
  });

  const sandGeo = new THREE.BufferGeometry();
  sandGeo.setAttribute("position", new THREE.Float32BufferAttribute(sandPositions, 3));
  sandGeo.setAttribute("aVelocity", new THREE.Float32BufferAttribute(sandVelocities, 3));
  sandGeo.setAttribute("aSeed", new THREE.Float32BufferAttribute(sandSeeds, 1));
  sandGeo.setAttribute("aLetter", new THREE.Float32BufferAttribute(sandLetterIdx, 1));

  const sandUniforms = {
    uDissolve: { value: 0.0 },
    uTime: { value: 0.0 },
    uPixelRatio: { value: Math.min(window.devicePixelRatio || 1, 2) },
  };
  const sandMat = new THREE.ShaderMaterial({
    vertexShader: SAND_VERTEX_SHADER,
    fragmentShader: SAND_FRAGMENT_SHADER,
    uniforms: sandUniforms,
    transparent: true,
    depthWrite: false,
    blending: THREE.AdditiveBlending,
  });
  const sandPoints = new THREE.Points(sandGeo, sandMat);
  scene.add(sandPoints);
  disposableGeos.push(sandGeo);
  disposableMats.push(sandMat);

  const updateResponsiveFraming = () => {
    const aspect = window.innerWidth / Math.max(1, window.innerHeight);
    const s = aspect < 0.85 ? Math.max(0.32, aspect * 0.62) : Math.min(1.02, aspect / 1.5);
    const xPos = aspect < 0.85 ? -0.35 : -0.92;
    const yPos = aspect < 0.85 ? 3.25 : 3.45;
    letterGroup.scale.setScalar(s);
    letterGroup.position.set(xPos, yPos, -2.5);
    sandPoints.scale.setScalar(s);
    sandPoints.position.copy(letterGroup.position);
  };
  updateResponsiveFraming();

  // Mark fallback DOM h1 transparent so only GPU letters render (preserving SR & SEO h1)
  const fallbackH1 = document.getElementById("hero-orbit-h1");
  fallbackH1?.classList.add("is-shader-active");

  let pointerX = 0;
  let pointerY = 0;
  let smoothPointerX = 0;
  let smoothPointerY = 0;
  let heroDissolve = 0;
  let servicesProgress = 0;
  let cloudProgress = 0;
  let isActive = true;

  const onPointerMove = (e: PointerEvent) => {
    pointerX = (e.clientX / Math.max(1, window.innerWidth)) * 2 - 1;
    pointerY = -((e.clientY / Math.max(1, window.innerHeight)) * 2 - 1);
  };
  window.addEventListener("pointermove", onPointerMove, { passive: true });

  const onResize = () => {
    camera.aspect = window.innerWidth / window.innerHeight;
    camera.updateProjectionMatrix();
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    renderer.setSize(window.innerWidth, window.innerHeight, false);
    sandUniforms.uPixelRatio.value = Math.min(window.devicePixelRatio || 1, 2);
    updateResponsiveFraming();
  };
  window.addEventListener("resize", onResize);

  // Per-letter distinct scroll-entry stagger velocities: O dips, R lifts, B holds, I rises, T sinks
  const letterStaggers = [-1.6, 1.35, -0.25, 1.75, -1.9];

  const renderFrame = (timeSec: number) => {
    if (!isActive) return;

    smoothPointerX += (pointerX - smoothPointerX) * 0.055;
    smoothPointerY += (pointerY - smoothPointerY) * 0.055;

    const breatheX = Math.sin(timeSec * 0.35) * 0.14;
    const breatheY = Math.cos(timeSec * 0.25) * 0.08;

    // Camera flythrough across 3D mountain terrain from Hero -> Services -> Cloud crest
    const targetCamX = smoothPointerX * 0.42 + breatheX + servicesProgress * 2.4 - cloudProgress * 1.1;
    const targetCamY =
      1.85 +
      smoothPointerY * 0.22 +
      breatheY +
      servicesProgress * 2.4 +
      cloudProgress * 3.4;
    const targetCamZ = 14.0 - servicesProgress * 9.5 - cloudProgress * 5.2;

    camera.position.set(targetCamX, targetCamY, targetCamZ);
    camera.lookAt(servicesProgress * 1.4, 1.15 + cloudProgress * 2.8, -11);

    // 3D Terrain rises up smoothly after Hero peak exits downward
    terrainMesh.position.y = THREE.MathUtils.lerp(-11.5, -2.1, Math.min(1, servicesProgress * 1.35));

    // Fog warmth blooms with Cloud golden sunrise flare
    if (scene.fog instanceof THREE.FogExp2) {
      scene.fog.color.lerpColors(fogColor, flareFogColor, Math.pow(cloudProgress, 1.15));
      scene.fog.density = THREE.MathUtils.lerp(0.032, 0.075, cloudProgress);
    }
    sunLight.intensity = THREE.MathUtils.lerp(2.4, 5.2, cloudProgress);

    // Hero ORBIT letters: stagger + granular dissolve
    const dissolve = Math.max(0, Math.min(1, heroDissolve));
    sandUniforms.uDissolve.value = dissolve;
    sandUniforms.uTime.value = timeSec;

    letterMeshes.forEach((mesh, idx) => {
      mesh.position.y = letterStaggers[idx] * dissolve;
      const u = letterUniformsList[idx];
      u.uDissolve.value = dissolve;
      u.uTime.value = timeSec;
      u.uPointerX.value = smoothPointerX;
      (u.uPointer.value as THREE.Vector2).set(smoothPointerX, smoothPointerY);
    });

    starPoints.rotation.y = timeSec * 0.012 + smoothPointerX * 0.04;
    renderer.render(scene, camera);
  };

  return {
    setScrollState(heroP: number, servP: number, cldP: number) {
      heroDissolve = heroP;
      servicesProgress = servP;
      cloudProgress = cldP;
    },
    setActive(active: boolean) {
      isActive = active;
    },
    renderFrame,
    dispose() {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("resize", onResize);
      disposableGeos.forEach((g) => g.dispose());
      disposableMats.forEach((m) => m.dispose());
      disposableTextures.forEach((t) => t.dispose());
      renderer.dispose();
    },
  };
}
