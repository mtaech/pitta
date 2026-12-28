#!/usr/bin/env python3
"""Fetch China national, provincial, and prefecture-level city GeoJSON from
Aliyun DataV GeoAtlas and convert them into self-contained Web Mercator SVGs.

Outputs under desktop/assets/maps/datav/:
  - 100000.svg
  - provinces/{adcode}.svg
  - cities/{adcode}.svg
  - index.json

Raw GeoJSON responses are cached under desktop/.scratch/datav-geojson/ so
reruns do not hammer the upstream service. Pass --force to re-download and
regenerate all outputs.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import math
import os
import re
import sys
import threading
import time
import urllib.error
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Any
from xml.sax.saxutils import escape

BASE_URL = "https://geo.datav.aliyun.com/areas_v3/bound"
USER_AGENT = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) PittaMapFetcher/1.0"

SVG_WIDTH = 800.0
SVG_HEIGHT = 600.0
SVG_PADDING = 24.0
DP_EPSILON_PX = 0.25
MAX_WORKERS = 6
MAX_RETRIES = 3
REQUEST_TIMEOUT = 25

DESKTOP_DIR = Path(__file__).resolve().parent.parent
OUTPUT_DIR = DESKTOP_DIR / "assets" / "maps" / "datav"
PROVINCES_DIR = OUTPUT_DIR / "provinces"
CITIES_DIR = OUTPUT_DIR / "cities"
CACHE_DIR = DESKTOP_DIR / ".scratch" / "datav-geojson"

ADCODE_RE = re.compile(r"^\d{6}$")
_PRINT_LOCK = threading.Lock()


def log(msg: str) -> None:
    with _PRINT_LOCK:
        print(msg, flush=True)


def norm_adcode(value: Any) -> str:
    if value is None:
        return ""
    return str(value).strip()


def is_six_digit_adcode(adcode: str) -> bool:
    return bool(ADCODE_RE.match(adcode))


def clamp_lat(lat: float) -> float:
    return max(-85.0, min(85.0, lat))


def lnglat_to_mercator(lng: float, lat: float) -> tuple[float, float]:
    mx = math.radians(lng)
    lat_c = clamp_lat(lat)
    my = math.log(math.tan(math.pi / 4.0 + math.radians(lat_c) / 2.0))
    return mx, my


def fmt_num(val: float) -> str:
    s = f"{val:.2f}".rstrip("0").rstrip(".")
    return "0" if s == "-0" or s == "" else s


def xml_attr(val: str) -> str:
    return escape(val, {'"': "&quot;", "'": "&apos;"})


def http_get_json(url: str) -> tuple[dict[str, Any] | None, int | None, str | None]:
    """Return (parsed_json, status_code, error_message)."""
    req = urllib.request.Request(
        url,
        headers={
            "User-Agent": USER_AGENT,
            "Accept": "application/json",
        },
    )
    last_err: str | None = None
    last_status: int | None = None
    for attempt in range(1, MAX_RETRIES + 1):
        try:
            with urllib.request.urlopen(req, timeout=REQUEST_TIMEOUT) as resp:
                status = getattr(resp, "status", 200)
                raw = resp.read()
                data = json.loads(raw.decode("utf-8"))
                return data, status, None
        except urllib.error.HTTPError as e:
            last_status = e.code
            last_err = f"HTTP {e.code}"
            if e.code == 404:
                return None, 404, last_err
            if e.code in (429, 500, 502, 503, 504) and attempt < MAX_RETRIES:
                time.sleep(1.0 * (2 ** (attempt - 1)))
                continue
            return None, e.code, last_err
        except Exception as e:  # URLError, timeout, JSONDecodeError, etc.
            last_err = f"{type(e).__name__}: {e}"
            if attempt < MAX_RETRIES:
                time.sleep(1.0 * (2 ** (attempt - 1)))
                continue
            return None, last_status, last_err
    return None, last_status, last_err


def load_cached_json(cache_path: Path) -> dict[str, Any] | None:
    if not cache_path.is_file():
        return None
    try:
        data = json.loads(cache_path.read_text(encoding="utf-8"))
        if isinstance(data, dict) and isinstance(data.get("features"), list):
            return data
    except Exception:
        return None
    return None


def fetch_area_geojson(
    adcode: str,
    children_num: int,
    force: bool = False,
) -> tuple[dict[str, Any], str]:
    """Fetch GeoJSON for an adcode with caching and _full -> plain 404 fallback."""
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    candidates: list[str] = []
    if children_num > 0:
        candidates.append(f"{adcode}_full.json")
        candidates.append(f"{adcode}.json")
    else:
        candidates.append(f"{adcode}.json")

    if not force:
        for fname in candidates:
            cached = load_cached_json(CACHE_DIR / fname)
            if cached is not None:
                return cached, f"{BASE_URL}/{fname}"

    errors: list[str] = []
    for fname in candidates:
        url = f"{BASE_URL}/{fname}"
        data, status, err = http_get_json(url)
        if data is not None and isinstance(data.get("features"), list):
            tmp = CACHE_DIR / f".{fname}.{threading.get_ident()}.tmp"
            target = CACHE_DIR / fname
            tmp.write_text(
                json.dumps(data, ensure_ascii=False, separators=(",", ":")),
                encoding="utf-8",
            )
            os.replace(tmp, target)
            return data, url
        if status == 404:
            errors.append(f"{fname}: 404")
            continue
        errors.append(f"{fname}: {err}")
        break

    raise RuntimeError(f"Failed to fetch {adcode} ({'; '.join(errors)})")


def iter_geometry_coords(geometry: dict[str, Any] | None):
    if not geometry:
        return
    gtype = geometry.get("type")
    coords = geometry.get("coordinates")
    if not coords:
        return
    if gtype == "Point":
        yield coords
    elif gtype in ("LineString", "MultiPoint"):
        for pt in coords:
            yield pt
    elif gtype in ("Polygon", "MultiLineString"):
        for line in coords:
            for pt in line:
                yield pt
    elif gtype == "MultiPolygon":
        for poly in coords:
            for ring in poly:
                for pt in ring:
                    yield pt


def point_line_distance_sq(
    p: tuple[float, float],
    a: tuple[float, float],
    b: tuple[float, float],
) -> float:
    dx = b[0] - a[0]
    dy = b[1] - a[1]
    if dx == 0.0 and dy == 0.0:
        return (p[0] - a[0]) ** 2 + (p[1] - a[1]) ** 2
    t = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy)
    if t < 0.0:
        t = 0.0
    elif t > 1.0:
        t = 1.0
    proj_x = a[0] + t * dx
    proj_y = a[1] + t * dy
    return (p[0] - proj_x) ** 2 + (p[1] - proj_y) ** 2


def dp_simplify_open(
    points: list[tuple[float, float]],
    eps: float,
) -> list[tuple[float, float]]:
    n = len(points)
    if n <= 2 or eps <= 0.0:
        return points
    eps_sq = eps * eps
    keep = bytearray(n)
    keep[0] = 1
    keep[n - 1] = 1
    stack: list[tuple[int, int]] = [(0, n - 1)]
    while stack:
        start, end = stack.pop()
        if end - start <= 1:
            continue
        a = points[start]
        b = points[end]
        max_dist = -1.0
        max_idx = start
        for i in range(start + 1, end):
            d = point_line_distance_sq(points[i], a, b)
            if d > max_dist:
                max_dist = d
                max_idx = i
        if max_dist > eps_sq:
            keep[max_idx] = 1
            stack.append((start, max_idx))
            stack.append((max_idx, end))
    return [points[i] for i in range(n) if keep[i]]


def simplify_ring(
    points: list[tuple[float, float]],
    eps: float,
) -> list[tuple[float, float]]:
    if len(points) < 4:
        return points
    # Drop duplicate closing vertex before splitting
    if points[0] == points[-1]:
        open_pts = points[:-1]
    else:
        open_pts = list(points)
    if len(open_pts) <= 3:
        return open_pts + [open_pts[0]]

    # Split closed ring at the point farthest from open_pts[0]
    p0 = open_pts[0]
    far_idx = max(
        range(1, len(open_pts)),
        key=lambda i: (open_pts[i][0] - p0[0]) ** 2 + (open_pts[i][1] - p0[1]) ** 2,
    )
    first_half = dp_simplify_open(open_pts[: far_idx + 1], eps)
    second_half = dp_simplify_open(open_pts[far_idx:] + [p0], eps)
    simplified = first_half[:-1] + second_half[:-1]

    # Deduplicate consecutive identical points after rounding check
    unique_count = len({(round(x, 2), round(y, 2)) for x, y in simplified})
    if len(simplified) >= 3 and unique_count >= 3:
        return simplified + [simplified[0]]
    # Preserve small islands
    return open_pts + [open_pts[0]]


def ring_to_svg_d(
    raw_ring: list[list[float]],
    scale: float,
    tx: float,
    ty: float,
    closed: bool,
) -> str:
    pts: list[tuple[float, float]] = []
    for pt in raw_ring:
        if len(pt) < 2:
            continue
        mx, my = lnglat_to_mercator(float(pt[0]), float(pt[1]))
        pts.append((mx * scale + tx, ty - my * scale))
    if closed:
        if len(pts) < 3:
            return ""
        pts = simplify_ring(pts, DP_EPSILON_PX)
        if len(pts) < 3:
            return ""
        body = pts[:-1]
    else:
        if len(pts) < 2:
            return ""
        pts = dp_simplify_open(pts, DP_EPSILON_PX)
        if len(pts) < 2:
            return ""
        body = pts

    # Emit compact M...L... path, collapsing consecutive identical rounded points
    cmds: list[str] = []
    prev_xy: tuple[str, str] | None = None
    for x, y in body:
        sx = fmt_num(x)
        sy = fmt_num(y)
        if (sx, sy) == prev_xy:
            continue
        prev_xy = (sx, sy)
        if not cmds:
            cmds.append(f"M{sx},{sy}")
        else:
            cmds.append(f"L{sx},{sy}")
    if closed:
        if len(cmds) < 3:
            return ""
        return "".join(cmds) + "Z"
    if len(cmds) < 2:
        return ""
    return "".join(cmds)


def geometry_to_svg_d(
    geometry: dict[str, Any] | None,
    scale: float,
    tx: float,
    ty: float,
) -> tuple[str, bool]:
    """Return (path_d, is_line_geometry)."""
    if not geometry:
        return "", False
    gtype = geometry.get("type")
    coords = geometry.get("coordinates")
    if not coords:
        return "", False
    parts: list[str] = []
    if gtype == "Polygon":
        for ring in coords:
            d = ring_to_svg_d(ring, scale, tx, ty, closed=True)
            if d:
                parts.append(d)
        return " ".join(parts), False
    if gtype == "MultiPolygon":
        for poly in coords:
            for ring in poly:
                d = ring_to_svg_d(ring, scale, tx, ty, closed=True)
                if d:
                    parts.append(d)
        return " ".join(parts), False
    if gtype == "LineString":
        d = ring_to_svg_d(coords, scale, tx, ty, closed=False)
        return d, True
    if gtype == "MultiLineString":
        for line in coords:
            d = ring_to_svg_d(line, scale, tx, ty, closed=False)
            if d:
                parts.append(d)
        return " ".join(parts), True
    return "", False


def build_svg_and_meta(
    geojson: dict[str, Any],
    adcode: str,
    rel_file: str,
    source_url: str,
    fallback_name: str,
    fallback_level: str,
    parent: str | None = None,
) -> tuple[str, dict[str, Any]]:
    features = geojson.get("features") or []

    lng_min = float("inf")
    lng_max = float("-inf")
    lat_min = float("inf")
    lat_max = float("-inf")
    mx_min = float("inf")
    mx_max = float("-inf")
    my_min = float("inf")
    my_max = float("-inf")

    for feat in features:
        for pt in iter_geometry_coords(feat.get("geometry")):
            if len(pt) < 2:
                continue
            lng = float(pt[0])
            lat = float(pt[1])
            if not (math.isfinite(lng) and math.isfinite(lat)):
                continue
            if lng < lng_min:
                lng_min = lng
            if lng > lng_max:
                lng_max = lng
            if lat < lat_min:
                lat_min = lat
            if lat > lat_max:
                lat_max = lat
            mx, my = lnglat_to_mercator(lng, lat)
            if mx < mx_min:
                mx_min = mx
            if mx > mx_max:
                mx_max = mx
            if my < my_min:
                my_min = my
            if my > my_max:
                my_max = my

    if not math.isfinite(mx_min) or not math.isfinite(mx_max):
        raise ValueError(f"No valid coordinates in GeoJSON for {adcode}")

    dx = mx_max - mx_min
    dy = my_max - my_min
    avail_w = SVG_WIDTH - 2.0 * SVG_PADDING
    avail_h = SVG_HEIGHT - 2.0 * SVG_PADDING
    if dx <= 0.0 and dy <= 0.0:
        scale = 1.0
    elif dx <= 0.0:
        scale = avail_h / dy
    elif dy <= 0.0:
        scale = avail_w / dx
    else:
        scale = min(avail_w / dx, avail_h / dy)

    pad_x = (SVG_WIDTH - dx * scale) / 2.0
    pad_y = (SVG_HEIGHT - dy * scale) / 2.0
    tx = pad_x - mx_min * scale
    ty = pad_y + my_max * scale

    region_paths: list[str] = []
    border_paths: list[str] = []
    children: list[dict[str, Any]] = []

    for feat in features:
        props = feat.get("properties") or {}
        f_adcode = norm_adcode(props.get("adcode"))
        f_name = str(props.get("name") or "").strip()
        f_level = str(props.get("level") or "").strip()
        d, is_line = geometry_to_svg_d(feat.get("geometry"), scale, tx, ty)
        if not d:
            continue

        is_border = (
            is_line
            or f_adcode.endswith("_JD")
            or (f_adcode != "" and not is_six_digit_adcode(f_adcode))
        )
        safe_id = re.sub(r"[^A-Za-z0-9_-]", "_", f_adcode or "unknown")
        if is_border:
            border_paths.append(
                f'    <path id="ad-{xml_attr(safe_id)}" '
                f'data-adcode="{xml_attr(f_adcode)}" '
                f'data-name="{xml_attr(f_name)}" '
                f'data-level="{xml_attr(f_level)}" '
                f'd="{d}" fill="none" stroke="#52525b" stroke-width="1" '
                f'stroke-linejoin="round" stroke-linecap="round" />'
            )
        else:
            region_paths.append(
                f'    <path id="ad-{xml_attr(safe_id)}" '
                f'data-adcode="{xml_attr(f_adcode)}" '
                f'data-name="{xml_attr(f_name)}" '
                f'data-level="{xml_attr(f_level)}" '
                f'd="{d}" fill="#e5e7eb" fill-opacity="0.65" '
                f'fill-rule="evenodd" stroke="#747569" stroke-width="0.8" '
                f'stroke-linejoin="round" />'
            )
            if is_six_digit_adcode(f_adcode) and f_adcode != adcode:
                child_entry: dict[str, Any] = {
                    "adcode": f_adcode,
                    "name": f_name,
                    "level": f_level,
                }
                if props.get("center"):
                    child_entry["center"] = props["center"]
                children.append(child_entry)

    if not region_paths and not border_paths:
        raise ValueError(f"Generated SVG for {adcode} has no paths")

    lines = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        f'<svg xmlns="http://www.w3.org/2000/svg" '
        f'width="{int(SVG_WIDTH)}" height="{int(SVG_HEIGHT)}" '
        f'viewBox="0 0 {int(SVG_WIDTH)} {int(SVG_HEIGHT)}">',
        '  <g id="regions">',
        *region_paths,
        "  </g>",
    ]
    if border_paths:
        lines.extend([
            '  <g id="borders">',
            *border_paths,
            "  </g>",
        ])
    lines.append("</svg>")
    svg_text = "\n".join(lines) + "\n"

    # Determine center from matching single feature or midpoint of bounds
    center: list[float] | None = None
    if len(features) == 1:
        props0 = features[0].get("properties") or {}
        if isinstance(props0.get("center"), list) and len(props0["center"]) == 2:
            center = [round(float(props0["center"][0]), 6), round(float(props0["center"][1]), 6)]
    if center is None:
        center = [round((lng_min + lng_max) / 2.0, 6), round((lat_min + lat_max) / 2.0, 6)]

    meta: dict[str, Any] = {
        "adcode": adcode,
        "name": fallback_name,
        "level": fallback_level,
        "file": rel_file,
        "sourceUrl": source_url,
        "mercator": {
            "scale": round(scale, 6),
            "tx": round(tx, 6),
            "ty": round(ty, 6),
        },
        "bounds": {
            "lngMin": round(lng_min, 6),
            "lngMax": round(lng_max, 6),
            "latMin": round(lat_min, 6),
            "latMax": round(lat_max, 6),
        },
        "center": center,
        "children": children,
    }
    if parent is not None:
        meta["parent"] = parent
    return svg_text, meta


def svg_looks_valid(path: Path) -> bool:
    if not path.is_file() or path.stat().st_size == 0:
        return False
    try:
        tree = ET.parse(path)
        root = tree.getroot()
        for elem in root.iter():
            tag = elem.tag.split("}")[-1]
            if tag == "path" and elem.attrib.get("d"):
                return True
        return False
    except Exception:
        return False


def write_text_atomic(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f".{path.name}.{threading.get_ident()}.tmp")
    tmp.write_text(text, encoding="utf-8")
    os.replace(tmp, path)


def process_area(
    task: dict[str, Any],
    force: bool,
) -> tuple[dict[str, Any], dict[str, Any]]:
    adcode = task["adcode"]
    name = task["name"]
    level = task["level"]
    parent = task.get("parent")
    children_num = int(task.get("childrenNum") or 0)
    out_path: Path = task["out_path"]
    rel_file: str = task["rel_file"]

    geojson, source_url = fetch_area_geojson(adcode, children_num, force=force)
    svg_text, meta = build_svg_and_meta(
        geojson=geojson,
        adcode=adcode,
        rel_file=rel_file,
        source_url=source_url,
        fallback_name=name,
        fallback_level=level,
        parent=parent,
    )
    if task.get("center"):
        meta["center"] = task["center"]

    if force or not svg_looks_valid(out_path):
        write_text_atomic(out_path, svg_text)
    return geojson, meta


def main() -> int:
    parser = argparse.ArgumentParser(description="Fetch Aliyun DataV GeoAtlas SVGs.")
    parser.add_argument(
        "--force",
        action="store_true",
        help="Re-download GeoJSON and regenerate existing SVG files.",
    )
    parser.add_argument(
        "--workers",
        type=int,
        default=MAX_WORKERS,
        help=f"Concurrent fetch workers (default: {MAX_WORKERS}).",
    )
    args = parser.parse_args()

    OUTPUT_DIR.mkdir(parents=True, exist_ok=True)
    PROVINCES_DIR.mkdir(parents=True, exist_ok=True)
    CITIES_DIR.mkdir(parents=True, exist_ok=True)
    CACHE_DIR.mkdir(parents=True, exist_ok=True)

    log("[1/3] Fetching national boundary 100000_full.json ...")
    country_task = {
        "adcode": "100000",
        "name": "中华人民共和国",
        "level": "country",
        "childrenNum": 34,
        "out_path": OUTPUT_DIR / "100000.svg",
        "rel_file": "100000.svg",
    }
    country_geojson, country_meta = process_area(country_task, force=args.force)

    province_tasks: list[dict[str, Any]] = []
    seen_provinces: set[str] = set()
    for feat in country_geojson.get("features") or []:
        props = feat.get("properties") or {}
        adcode = norm_adcode(props.get("adcode"))
        if not is_six_digit_adcode(adcode) or adcode == "100000":
            continue
        if adcode in seen_provinces:
            continue
        seen_provinces.add(adcode)
        province_tasks.append({
            "adcode": adcode,
            "name": str(props.get("name") or "").strip(),
            "level": str(props.get("level") or "province").strip(),
            "parent": "100000",
            "childrenNum": int(props.get("childrenNum") or 0),
            "center": props.get("center"),
            "out_path": PROVINCES_DIR / f"{adcode}.svg",
            "rel_file": f"provinces/{adcode}.svg",
        })

    log(f"[2/3] Fetching {len(province_tasks)} provinces (workers={args.workers}) ...")
    provinces_meta: dict[str, dict[str, Any]] = {}
    city_tasks: list[dict[str, Any]] = []
    seen_cities: set[str] = set()
    failures: list[str] = []

    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
        fut_map = {
            pool.submit(process_area, task, args.force): task
            for task in province_tasks
        }
        for fut in concurrent.futures.as_completed(fut_map):
            task = fut_map[fut]
            try:
                p_geojson, p_meta = fut.result()
                provinces_meta[task["adcode"]] = p_meta
                for feat in p_geojson.get("features") or []:
                    props = feat.get("properties") or {}
                    c_adcode = norm_adcode(props.get("adcode"))
                    c_level = str(props.get("level") or "").strip()
                    if (
                        c_level == "city"
                        and is_six_digit_adcode(c_adcode)
                        and c_adcode != task["adcode"]
                        and c_adcode not in seen_cities
                    ):
                        seen_cities.add(c_adcode)
                        city_tasks.append({
                            "adcode": c_adcode,
                            "name": str(props.get("name") or "").strip(),
                            "level": c_level,
                            "parent": task["adcode"],
                            "childrenNum": int(props.get("childrenNum") or 0),
                            "center": props.get("center"),
                            "out_path": CITIES_DIR / f"{c_adcode}.svg",
                            "rel_file": f"cities/{c_adcode}.svg",
                        })
            except Exception as e:
                failures.append(f"province {task['adcode']} ({task['name']}): {e}")
                log(f"  ERROR province {task['adcode']} ({task['name']}): {e}")

    log(f"[3/3] Fetching {len(city_tasks)} cities (workers={args.workers}) ...")
    cities_meta: dict[str, dict[str, Any]] = {}
    done_cities = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
        fut_map = {
            pool.submit(process_area, task, args.force): task
            for task in city_tasks
        }
        for fut in concurrent.futures.as_completed(fut_map):
            task = fut_map[fut]
            done_cities += 1
            try:
                _, c_meta = fut.result()
                cities_meta[task["adcode"]] = c_meta
            except Exception as e:
                failures.append(f"city {task['adcode']} ({task['name']}): {e}")
                log(f"  ERROR city {task['adcode']} ({task['name']}): {e}")
            if done_cities % 50 == 0 or done_cities == len(city_tasks):
                log(f"  Progress: {done_cities}/{len(city_tasks)} cities")

    index = {
        "source": f"{BASE_URL}/",
        "width": int(SVG_WIDTH),
        "height": int(SVG_HEIGHT),
        "padding": int(SVG_PADDING),
        "viewBox": f"0 0 {int(SVG_WIDTH)} {int(SVG_HEIGHT)}",
        "counts": {
            "country": 1,
            "provinces": len(provinces_meta),
            "cities": len(cities_meta),
        },
        "country": country_meta,
        "provinces": dict(sorted(provinces_meta.items())),
        "cities": dict(sorted(cities_meta.items())),
    }
    write_text_atomic(
        OUTPUT_DIR / "index.json",
        json.dumps(index, ensure_ascii=False, indent=2) + "\n",
    )

    log(
        f"Done: country=1, provinces={len(provinces_meta)}, "
        f"cities={len(cities_meta)}, failures={len(failures)}"
    )
    if failures:
        log("Failures:")
        for msg in failures:
            log(f"  - {msg}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
