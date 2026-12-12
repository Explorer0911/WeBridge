"""Generate crisp vector SVG, 1024px PNG, and multi-size Windows ICO assets for WeBridge."""
import argparse
from io import BytesIO
from pathlib import Path
import struct

ICONS_DIR = Path(__file__).resolve().parents[2] / "assets" / "icons"
APP_SIZES = (16, 20, 24, 32, 48, 64, 128, 256)
TRAY_SIZES = (16, 20, 24, 32, 48)
PNG_SIZE = 1024

# Tile occupies [4, 96] x [4, 96] in a 100x100 viewBox (4% symmetric margin).
# Helper converts tile-local coordinates (u, v in 0..100, matching reference geometry)
# into 100x100 icon coordinates: X = 4 + 0.92*u, Y = 4 + 0.92*v.
TILE_MIN = 4.0
TILE_SCALE = 0.92
TILE_RADIUS = 22.0


def _tx(u: float) -> float:
    return TILE_MIN + TILE_SCALE * u


def _ty(v: float) -> float:
    return TILE_MIN + TILE_SCALE * v


def _map_curves(curves):
    return [tuple((_tx(x), _ty(y)) for x, y in seg) for seg in curves]


def _mirror_curves(curves):
    return [tuple((100.0 - x, y) for x, y in seg) for seg in curves]


def _curves_to_svg_path(curves) -> str:
    parts = [f"M{curves[0][0][0]:.2f} {curves[0][0][1]:.2f}"]
    for seg in curves:
        if len(seg) == 2:
            parts.append(f"L{seg[1][0]:.2f} {seg[1][1]:.2f}")
        else:
            _, p1, p2, p3 = seg
            parts.append(f"C{p1[0]:.2f} {p1[1]:.2f} {p2[0]:.2f} {p2[1]:.2f} {p3[0]:.2f} {p3[1]:.2f}")
    parts.append("Z")
    return " ".join(parts)


# Exact reference folded-ribbon geometry in tile-local space (0..100):
# Layer 1: Upper horizontal shoulder curving down into the valley (back layer).
_SHOULDER_L_LOCAL = [
    ((-1.0, 23.6), (14.5, 23.6)),
    ((14.5, 23.6), (22.2, 23.6), (26.2, 27.6), (28.0, 35.5)),
    ((28.0, 35.5), (30.5, 46.5), (33.5, 58.0), (36.0, 68.5)),
    ((36.0, 68.5), (26.0, 68.8)),
    ((26.0, 68.8), (23.0, 55.5), (19.6, 43.0), (17.8, 35.5)),
    ((17.8, 35.5), (17.0, 32.0), (14.8, 31.0), (11.5, 31.0)),
    ((11.5, 31.0), (-1.0, 31.0)),
]

# Layer 2: Sweeping lower wing arc crossing IN FRONT OF Layer 1 into the valley.
_WING_L_LOCAL = [
    ((-1.0, 34.3), (11.5, 34.9), (22.2, 38.0), (28.8, 45.8)),
    ((28.8, 45.8), (32.5, 50.5), (35.5, 57.0), (37.5, 65.5)),
    ((37.5, 65.5), (24.6, 69.5)),
    ((24.6, 69.5), (22.8, 60.0), (20.8, 50.5), (18.0, 45.0)),
    ((18.0, 45.0), (14.6, 40.5), (9.2, 38.6), (-1.0, 38.0)),
]

# Layer 3: Front inner V-arms + smooth rounded bottom U-turns + circular center ring.
_ARM_L_LOCAL = [
    ((41.9, 41.2), (35.8, 53.6), (30.6, 64.2), (29.2, 66.8)),
    ((29.2, 66.8), (27.6, 69.4), (25.6, 69.7), (24.6, 69.2)),
    ((24.6, 69.2), (24.8, 73.6), (27.9, 76.3), (32.0, 76.3)),
    ((32.0, 76.3), (35.4, 76.3), (37.5, 74.3), (39.1, 71.0)),
    ((39.1, 71.0), (42.8, 63.5), (46.5, 56.0), (50.0, 48.86)),
    ((50.0, 48.86), (50.0, 39.5)),
    ((50.0, 39.5), (41.9, 41.2)),
]

RING_CX = _tx(50.0)
RING_CY = _ty(36.23)
RING_RO = TILE_SCALE * 8.72
RING_RI = TILE_SCALE * 4.42

SHOULDER_L = _map_curves(_SHOULDER_L_LOCAL)
SHOULDER_R = _mirror_curves(SHOULDER_L)
WING_L = _map_curves(_WING_L_LOCAL)
WING_R = _mirror_curves(WING_L)
ARM_L = _map_curves(_ARM_L_LOCAL)
ARM_R = _mirror_curves(ARM_L)


def build_svg_source() -> str:
    p_sh_l = _curves_to_svg_path(SHOULDER_L)
    p_sh_r = _curves_to_svg_path(SHOULDER_R)
    p_wg_l = _curves_to_svg_path(WING_L)
    p_wg_r = _curves_to_svg_path(WING_R)
    p_ar_l = _curves_to_svg_path(ARM_L)
    p_ar_r = _curves_to_svg_path(ARM_R)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" fill="none">
  <defs>
    <clipPath id="tileClip">
      <rect x="4" y="4" width="92" height="92" rx="22"/>
    </clipPath>
    <mask id="ringHoleMask">
      <rect width="100" height="100" fill="#FFFFFF"/>
      <circle cx="{RING_CX:.2f}" cy="{RING_CY:.2f}" r="{RING_RI:.2f}" fill="#000000"/>
    </mask>
    <linearGradient id="bg" x1="6" y1="6" x2="94" y2="94" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#0EA5E9"/>
      <stop offset="46%" stop-color="#2563EB"/>
      <stop offset="100%" stop-color="#6D28D9"/>
    </linearGradient>
    <radialGradient id="glowTL" cx="18" cy="18" r="52" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#38BDF8" stop-opacity="0.46"/>
      <stop offset="100%" stop-color="#0EA5E9" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="glowBR" cx="84" cy="84" r="54" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#A855F7" stop-opacity="0.40"/>
      <stop offset="100%" stop-color="#6D28D9" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="rim" x1="10" y1="8" x2="90" y2="92" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.42"/>
      <stop offset="50%" stop-color="#BFDBFE" stop-opacity="0.16"/>
      <stop offset="100%" stop-color="#DDD6FE" stop-opacity="0.28"/>
    </linearGradient>
    <linearGradient id="shoulderGrad" x1="50" y1="25" x2="50" y2="70" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#FFFFFF"/>
      <stop offset="22%" stop-color="#F6F9FF"/>
      <stop offset="65%" stop-color="#D2E2FF"/>
      <stop offset="100%" stop-color="#A3C2FA"/>
    </linearGradient>
    <linearGradient id="leftWing" x1="4" y1="36" x2="36" y2="69" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#67E8F9"/>
      <stop offset="46%" stop-color="#2DD4BF"/>
      <stop offset="100%" stop-color="#10B981"/>
    </linearGradient>
    <linearGradient id="rightWing" x1="96" y1="36" x2="64" y2="69" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#FEF08A"/>
      <stop offset="46%" stop-color="#FBBF24"/>
      <stop offset="100%" stop-color="#F97316"/>
    </linearGradient>
    <linearGradient id="frontW" x1="50" y1="29" x2="50" y2="75" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#FFFFFF"/>
      <stop offset="72%" stop-color="#F8FAFF"/>
      <stop offset="100%" stop-color="#E4ECFF"/>
    </linearGradient>
  </defs>
  <g clip-path="url(#tileClip)">
    <rect x="4" y="4" width="92" height="92" rx="22" fill="url(#bg)"/>
    <rect x="4" y="4" width="92" height="92" rx="22" fill="url(#glowTL)"/>
    <rect x="4" y="4" width="92" height="92" rx="22" fill="url(#glowBR)"/>
    <!-- Layer 1: Upper horizontal shoulders curving down into valleys -->
    <g transform="translate(0 2.1)" opacity="0.24">
      <path d="{p_sh_l}" fill="#0F172A"/>
      <path d="{p_sh_r}" fill="#0F172A"/>
    </g>
    <path d="{p_sh_l}" fill="url(#shoulderGrad)"/>
    <path d="{p_sh_r}" fill="url(#shoulderGrad)"/>
    <!-- Layer 2: Sweeping lower wings crossing over shoulders -->
    <g transform="translate(0 2.0)" opacity="0.24">
      <path d="{p_wg_l}" fill="#0F172A"/>
      <path d="{p_wg_r}" fill="#0F172A"/>
    </g>
    <path d="{p_wg_l}" fill="url(#leftWing)"/>
    <path d="{p_wg_r}" fill="url(#rightWing)"/>
    <!-- Layer 3: Front crisp white V-arms, smooth bottom U-turns & center ring -->
    <g mask="url(#ringHoleMask)">
      <g transform="translate(0 2.1)" opacity="0.26">
        <path d="{p_ar_l}" fill="#1E1B4B"/>
        <path d="{p_ar_r}" fill="#1E1B4B"/>
        <circle cx="{RING_CX:.2f}" cy="{RING_CY:.2f}" r="{RING_RO:.2f}" fill="#1E1B4B"/>
      </g>
      <path d="{p_ar_l}" fill="url(#frontW)"/>
      <path d="{p_ar_r}" fill="url(#frontW)"/>
      <circle cx="{RING_CX:.2f}" cy="{RING_CY:.2f}" r="{RING_RO:.2f}" fill="url(#frontW)"/>
    </g>
  </g>
  <rect x="5" y="5" width="90" height="90" rx="21" stroke="url(#rim)" stroke-width="1.6"/>
</svg>
"""


SVG_SOURCE = build_svg_source()


def _smoothstep(edge0: float, edge1: float, x):
    import numpy as np

    t = np.clip((x - edge0) / (edge1 - edge0), 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def _sample_closed_curves(curves, scale: float, dy: float = 0.0, steps: int = 36):
    import numpy as np

    pts = []
    t = np.linspace(0.0, 1.0, steps, dtype=np.float32)
    mt = 1.0 - t
    w0 = mt * mt * mt
    w1 = 3.0 * mt * mt * t
    w2 = 3.0 * mt * t * t
    w3 = t * t * t
    for seg in curves:
        if len(seg) == 2:
            pts.append((seg[0][0] * scale, (seg[0][1] + dy) * scale))
            pts.append((seg[1][0] * scale, (seg[1][1] + dy) * scale))
        else:
            p0, p1, p2, p3 = seg
            xs = (w0 * p0[0] + w1 * p1[0] + w2 * p2[0] + w3 * p3[0]) * scale
            ys = (w0 * p0[1] + w1 * p1[1] + w2 * p2[1] + w3 * p3[1] + dy) * scale
            pts.extend(zip(xs.tolist(), ys.tolist()))
    return pts


def _rasterize_polys(res: int, curves_list, dy: float = 0.0, blur_px: float = 0.0):
    import numpy as np
    from PIL import Image, ImageDraw, ImageFilter

    img = Image.new("L", (res, res), 0)
    draw = ImageDraw.Draw(img)
    scale = res / 100.0
    for curves in curves_list:
        draw.polygon(_sample_closed_curves(curves, scale, dy=dy), fill=255)
    if blur_px > 0.0:
        img = img.filter(ImageFilter.GaussianBlur(radius=blur_px))
    return np.asarray(img, dtype=np.float32) * (1.0 / 255.0)


def _rounded_rect_sdf(px, py, half_size: float = 46.0, radius: float = 22.0):
    import numpy as np

    qx = np.abs(px - 50.0) - (half_size - radius)
    qy = np.abs(py - 50.0) - (half_size - radius)
    outside = np.hypot(np.maximum(qx, 0.0), np.maximum(qy, 0.0))
    inside = np.minimum(np.maximum(qx, qy), 0.0)
    return outside + inside - radius


def _color_ramp(t, stops):
    import numpy as np

    rgb = np.zeros(t.shape + (3,), dtype=np.float32)
    t_clamped = np.clip(t, 0.0, 1.0)
    for i in range(len(stops) - 1):
        p0, c0 = stops[i]
        p1, c1 = stops[i + 1]
        mask = (t_clamped >= p0) & (t_clamped <= p1 if i == len(stops) - 2 else t_clamped < p1)
        if np.any(mask):
            local = (t_clamped[mask] - p0) / max(1e-6, p1 - p0)
            for ch in range(3):
                rgb[..., ch][mask] = c0[ch] * (1.0 - local) + c1[ch] * local
    return rgb


def _blend(dst_rgb, dst_a, src_rgb, src_a):
    import numpy as np

    sa = np.clip(src_a, 0.0, 1.0)[..., None]
    da = np.clip(dst_a, 0.0, 1.0)[..., None]
    out_a = sa + da * (1.0 - sa)
    safe_a = np.where(out_a > 1e-6, out_a, 1.0)
    out_rgb = (src_rgb * sa + dst_rgb * da * (1.0 - sa)) / safe_a
    return out_rgb, out_a[..., 0]


def render_icon(size: int):
    """Render WeBridge icon with exact reference folded-ribbon shapes and vivid crisp colors."""
    import numpy as np
    from PIL import Image, ImageDraw, ImageFilter

    ss = 4 if size <= 256 else 2
    res = size * ss
    scale = res / 100.0
    coords = (np.arange(res, dtype=np.float32) + 0.5) * (100.0 / res)
    px, py = np.meshgrid(coords, coords)
    aa = 100.0 / res

    # Subtle optical hole slightly tighter at tiny <=24px icons so the ring stays bold & crisp.
    ring_ri = RING_RI - (0.35 if size <= 20 else 0.15 if size <= 32 else 0.0)
    shadow_blur = max(1.0, 1.45 * scale)

    # 1. Rounded square tile base with vivid cyan -> royal blue -> deep violet gradient.
    tile_sdf = _rounded_rect_sdf(px, py, 46.0, TILE_RADIUS)
    tile_alpha = 1.0 - _smoothstep(-aa, aa, tile_sdf)

    bg_t = np.clip(((px - 6.0) + (py - 6.0)) / 176.0, 0.0, 1.0)
    rgb = _color_ramp(
        bg_t,
        [
            (0.0, (14.0, 165.0, 233.0)),
            (0.46, (37.0, 99.0, 235.0)),
            (1.0, (109.0, 40.0, 217.0)),
        ],
    )
    alpha = tile_alpha

    glow_tl = np.clip(1.0 - np.hypot(px - 18.0, py - 18.0) / 52.0, 0.0, 1.0) ** 1.7
    rgb, alpha = _blend(
        rgb,
        alpha,
        np.broadcast_to(np.array([56.0, 189.0, 248.0], dtype=np.float32), rgb.shape),
        glow_tl * 0.44 * tile_alpha,
    )
    glow_br = np.clip(1.0 - np.hypot(px - 84.0, py - 84.0) / 54.0, 0.0, 1.0) ** 1.7
    rgb, alpha = _blend(
        rgb,
        alpha,
        np.broadcast_to(np.array([168.0, 85.0, 247.0], dtype=np.float32), rgb.shape),
        glow_br * 0.38 * tile_alpha,
    )

    dark_bg = np.broadcast_to(np.array([15.0, 23.0, 42.0], dtype=np.float32), rgb.shape)
    dark_indigo = np.broadcast_to(np.array([30.0, 27.0, 75.0], dtype=np.float32), rgb.shape)

    # 2. Layer 1: Upper horizontal shoulders curving down into the valleys (back layer).
    sh_shadow = _rasterize_polys(res, [SHOULDER_L, SHOULDER_R], dy=2.1, blur_px=shadow_blur)
    rgb, alpha = _blend(rgb, alpha, dark_bg, sh_shadow * 0.24 * tile_alpha)

    sh_mask = _rasterize_polys(res, [SHOULDER_L, SHOULDER_R]) * tile_alpha
    # Glossy dual-band ribbon shading: crisp pure white upper face -> cool ice-blue lower/descending face.
    sh_t = np.clip((py - _ty(23.6)) / (_ty(69.5) - _ty(23.6)), 0.0, 1.0)
    sh_rgb = _color_ramp(
        sh_t,
        [
            (0.0, (255.0, 255.0, 255.0)),
            (0.16, (248.0, 251.0, 255.0)),
            (0.55, (212.0, 228.0, 255.0)),
            (1.0, (162.0, 193.0, 250.0)),
        ],
    )
    rgb, alpha = _blend(rgb, alpha, sh_rgb, sh_mask)

    # 3. Layer 2: Sweeping lower wings crossing IN FRONT OF shoulders (emerald left, amber-gold right).
    wing_shadow = _rasterize_polys(res, [WING_L, WING_R], dy=2.0, blur_px=shadow_blur)
    rgb, alpha = _blend(rgb, alpha, dark_bg, wing_shadow * 0.25 * tile_alpha)

    lw_mask = _rasterize_polys(res, [WING_L]) * tile_alpha
    lw_t = np.clip(((px - 4.0) / 33.0) * 0.55 + ((py - _ty(34.3)) / (_ty(69.5) - _ty(34.3))) * 0.45, 0.0, 1.0)
    lw_rgb = _color_ramp(
        lw_t,
        [
            (0.0, (103.0, 232.0, 249.0)),
            (0.46, (45.0, 212.0, 191.0)),
            (1.0, (16.0, 185.0, 129.0)),
        ],
    )
    # Subtle depth shading near bottom under-fold where wing tucks behind front white U-turn.
    fold_shade = _smoothstep(_ty(56.0), _ty(70.0), py) * 0.20
    lw_rgb = lw_rgb * (1.0 - fold_shade[..., None])
    rgb, alpha = _blend(rgb, alpha, lw_rgb, lw_mask)

    rw_mask = _rasterize_polys(res, [WING_R]) * tile_alpha
    rw_t = np.clip(((96.0 - px) / 33.0) * 0.55 + ((py - _ty(34.3)) / (_ty(69.5) - _ty(34.3))) * 0.45, 0.0, 1.0)
    rw_rgb = _color_ramp(
        rw_t,
        [
            (0.0, (254.0, 240.0, 138.0)),
            (0.46, (251.0, 191.0, 36.0)),
            (1.0, (249.0, 115.0, 22.0)),
        ],
    )
    rw_rgb = rw_rgb * (1.0 - fold_shade[..., None])
    rgb, alpha = _blend(rgb, alpha, rw_rgb, rw_mask)

    # 4. Layer 3: Front crisp pure-white inner V-arms + smooth bottom U-turns + circular center ring.
    hole_dist = np.hypot(px - RING_CX, py - RING_CY) - ring_ri
    outside_hole = _smoothstep(-aa, aa, hole_dist)

    # Rasterize front arms + outer ring circle together for shadow and crisp union.
    front_sh_img = Image.new("L", (res, res), 0)
    d_sh = ImageDraw.Draw(front_sh_img)
    for curves in (ARM_L, ARM_R):
        d_sh.polygon(_sample_closed_curves(curves, scale, dy=2.1), fill=255)
    rcx_px, rcy_sh_px, rro_px = RING_CX * scale, (RING_CY + 2.1) * scale, RING_RO * scale
    d_sh.ellipse((rcx_px - rro_px, rcy_sh_px - rro_px, rcx_px + rro_px, rcy_sh_px + rro_px), fill=255)
    front_sh_img = front_sh_img.filter(ImageFilter.GaussianBlur(radius=shadow_blur))
    front_shadow = (np.asarray(front_sh_img, dtype=np.float32) * (1.0 / 255.0)) * outside_hole * tile_alpha
    rgb, alpha = _blend(rgb, alpha, dark_indigo, front_shadow * 0.26)

    arms_mask = _rasterize_polys(res, [ARM_L, ARM_R])
    ring_outer_mask = 1.0 - _smoothstep(-aa, aa, np.hypot(px - RING_CX, py - RING_CY) - RING_RO)
    front_mask = np.maximum(arms_mask, ring_outer_mask) * outside_hole * tile_alpha

    front_t = np.clip((py - _ty(27.5)) / (_ty(76.3) - _ty(27.5)), 0.0, 1.0)
    front_rgb = _color_ramp(
        front_t,
        [
            (0.0, (255.0, 255.0, 255.0)),
            (0.72, (248.0, 250.0, 255.0)),
            (1.0, (226.0, 235.0, 255.0)),
        ],
    )
    rgb, alpha = _blend(rgb, alpha, front_rgb, front_mask)

    # 5. Crisp subtle glass inner rim.
    rim_w = 1.9 if size <= 32 else 1.6
    rim_dist = np.abs(tile_sdf + rim_w * 0.7) - rim_w * 0.5
    rim_mask = (1.0 - _smoothstep(-aa, aa, rim_dist)) * tile_alpha
    rim_rgb = _color_ramp(
        bg_t,
        [
            (0.0, (255.0, 255.0, 255.0)),
            (0.5, (191.0, 219.0, 254.0)),
            (1.0, (221.0, 214.0, 254.0)),
        ],
    )
    rgb, alpha = _blend(rgb, alpha, rim_rgb, rim_mask * 0.30)

    # Premultiplied-alpha box downsample for crisp subpixel anti-aliasing.
    premul = np.empty((res, res, 4), dtype=np.float32)
    premul[..., :3] = rgb * alpha[..., None]
    premul[..., 3] = alpha
    premul = premul.reshape(size, ss, size, ss, 4).mean(axis=(1, 3))
    out_a = premul[..., 3]
    safe_out_a = np.where(out_a > 1e-6, out_a, 1.0)
    out_rgba = np.empty((size, size, 4), dtype=np.uint8)
    out_rgba[..., :3] = np.clip(np.round(premul[..., :3] / safe_out_a[..., None]), 0, 255).astype(np.uint8)
    out_rgba[..., 3] = np.clip(np.round(out_a * 255.0), 0, 255).astype(np.uint8)
    return Image.fromarray(out_rgba, mode="RGBA")


def png_bytes(size: int) -> bytes:
    image = render_icon(size)
    with BytesIO() as output:
        image.save(output, format="PNG", optimize=True)
        return output.getvalue()


def png_ico(frames: list[tuple[int, bytes]]) -> bytes:
    directory = bytearray(struct.pack("<HHH", 0, 1, len(frames)))
    offset = len(directory) + 16 * len(frames)
    for size, frame in frames:
        dimension = 0 if size == 256 else size
        directory.extend(struct.pack("<BBBBHHII", dimension, dimension, 0, 0, 1, 32, len(frame), offset))
        offset += len(frame)
    return bytes(directory) + b"".join(frame for _, frame in frames)


def ensure_icons(icons_dir: Path = ICONS_DIR, force: bool = True):
    icons_dir.mkdir(parents=True, exist_ok=True)
    outputs = [icons_dir / name for name in ("webridge.svg", "webridge.png", "webridge.ico", "webridge-tray.ico")]
    if not force and all(path.is_file() and path.stat().st_size > 0 for path in outputs):
        return

    outputs[0].write_text(SVG_SOURCE, encoding="utf-8")
    outputs[1].write_bytes(png_bytes(PNG_SIZE))
    frames = {size: png_bytes(size) for size in set(APP_SIZES + TRAY_SIZES)}
    outputs[2].write_bytes(png_ico([(size, frames[size]) for size in APP_SIZES]))
    outputs[3].write_bytes(png_ico([(size, frames[size]) for size in TRAY_SIZES]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--icons-dir", type=Path, default=ICONS_DIR)
    parser.add_argument("--if-missing", action="store_true")
    args = parser.parse_args()
    ensure_icons(args.icons_dir, force=not args.if_missing)
    print(f"WeBridge icons ready in {args.icons_dir}")
