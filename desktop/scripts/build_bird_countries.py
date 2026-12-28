#!/usr/bin/env python3
"""构建全球各国/地区鸟种分布表 `data/taxon/bird_countries.json`。

数据来源：
1. GBIF Occurrence API（`taxonKey=212` Aves）：按国家 ISO 3166-1 alpha-2 拉取 `SPECIES_KEY` facet，
   获得全球各国/地区的鸟种出现记录；
2. GBIF Backbone Species API：将 `speciesKey` 映射为拉丁学名 `canonicalName`；
3. 本地 `data/taxon/birdtrace_map.json`、`data/taxon/txt_emb_bioclip-2.json` 与 `data/taxon/bird_regions.json`：
   - 为本地两套分类器中因属名拆分未直接命中 GBIF `canonicalName` 的鸟种做 `/v1/species/match` 同物异名桥接；
   - 将中国（`CN`）与 `HK`/`MO`/`TW`、`birdtrace_map.json` 的 `in_china`、`bird_regions.json` 合并，
     确保「中国（全国）」与既有中国名录完全一致。

输出格式（schema = 1）：
{
  "schema": 1,
  "source": "GBIF Aves occurrence facets",
  "countries": ["AD", "AE", ...],
  "species": {
    "Passer montanus": ["AT", "BE", "CN", "JP", ...]
  }
}

用法示例：
    python3 scripts/build_bird_countries.py \
        --taxon-dir data/taxon \
        --output data/taxon/bird_countries.json
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

GBIF_BASE = "https://api.gbif.org/v1"
AVES_TAXON_KEY = 212
BACKBONE_DATASET_KEY = "d7dddbf4-2cf0-4f39-9b2a-bb099caae36c"

# 归并入中国（CN）的地区代码（二级省份下拉已含台湾省、香港特别行政区、澳门特别行政区）
CHINA_MERGE_CODES = {"CN", "HK", "MO", "TW"}
# 排除非国家/公海/未知代码
EXCLUDED_CODES = {"XZ", "ZZ", "AQ"}


def fetch_json(url: str, retries: int = 7, timeout: float = 30.0) -> dict:
    last_err: Exception | None = None
    for attempt in range(retries):
        try:
            req = urllib.request.Request(
                url,
                headers={"User-Agent": "photo-tool-build-bird-countries/1.0"},
            )
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            last_err = exc
            if exc.code == 429:
                retry_after = exc.headers.get("Retry-After")
                wait = float(retry_after) if retry_after and retry_after.isdigit() else (2.0 * (attempt + 1))
                time.sleep(min(wait, 20.0))
            elif exc.code >= 500:
                time.sleep(1.5 * (attempt + 1))
            else:
                raise
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as exc:
            last_err = exc
            time.sleep(1.0 * (attempt + 1))
    raise RuntimeError(f"请求失败 {url}: {last_err}")


def fetch_all_countries() -> list[tuple[str, int]]:
    url = (
        f"{GBIF_BASE}/occurrence/search"
        f"?taxonKey={AVES_TAXON_KEY}&facet=country&facetLimit=300&limit=0"
    )
    data = fetch_json(url)
    counts = data["facets"][0]["counts"]
    return [(item["name"].upper(), int(item["count"])) for item in counts]


def fetch_country_species(code: str, total_occ: int) -> tuple[str, list[int]]:
    # 观测总量极大的国家过滤单条孤立坐标噪点（count >= 2）；数据较少的国家保留 >= 1
    min_count = 2 if total_occ >= 100_000 else 1
    page_size = 1000
    offset = 0
    keys: list[int] = []
    while True:
        url = (
            f"{GBIF_BASE}/occurrence/search"
            f"?taxonKey={AVES_TAXON_KEY}&country={urllib.parse.quote(code)}"
            f"&facet=speciesKey&facetLimit={page_size}&facetOffset={offset}&limit=0"
        )
        data = fetch_json(url)
        counts = data["facets"][0]["counts"]
        if not counts:
            break
        hit_floor = False
        for item in counts:
            cnt = int(item["count"])
            if cnt < min_count:
                hit_floor = True
                break
            try:
                keys.append(int(item["name"]))
            except ValueError:
                pass
        if hit_floor or len(counts) < page_size:
            break
        offset += page_size
    return code, keys


def fetch_aves_backbone_page(offset: int, limit: int = 1000) -> dict[int, str]:
    url = (
        f"{GBIF_BASE}/species/search"
        f"?datasetKey={BACKBONE_DATASET_KEY}&highertaxonKey={AVES_TAXON_KEY}"
        f"&rank=SPECIES&status=ACCEPTED&limit={limit}&offset={offset}"
    )
    data = fetch_json(url)
    out: dict[int, str] = {}
    for row in data.get("results", []):
        key = row.get("key")
        name = row.get("canonicalName")
        if isinstance(key, int) and isinstance(name, str) and name.strip():
            out[key] = name.strip()
    return out


def fetch_single_species_name(key: int) -> tuple[int, str | None]:
    url = f"{GBIF_BASE}/species/{key}"
    try:
        data = fetch_json(url, retries=3, timeout=15.0)
        name = data.get("canonicalName") or data.get("species")
        if isinstance(name, str) and name.strip():
            return key, name.strip()
    except Exception:
        pass
    return key, None


def match_latin_to_species_key(latin: str) -> tuple[str, int | None]:
    qs = urllib.parse.urlencode(
        {"kingdom": "Animalia", "class": "Aves", "name": latin}
    )
    url = f"{GBIF_BASE}/species/match?{qs}"
    try:
        data = fetch_json(url, retries=3, timeout=15.0)
        if data.get("matchType") in ("EXACT", "HIGHERRANK") and data.get("rank") == "SPECIES":
            sk = data.get("speciesKey") or data.get("usageKey")
            if isinstance(sk, int):
                return latin, sk
    except Exception:
        pass
    return latin, None


def load_local_bird_names(taxon_dir: Path) -> tuple[set[str], set[str], dict[str, str]]:
    """返回 (所有本地鸟种拉丁名, 中国鸟种拉丁名, latin->region_key 映射)。"""
    all_birds: set[str] = set()
    china_birds: set[str] = set()
    region_keys: dict[str, str] = {}

    bt_path = taxon_dir / "birdtrace_map.json"
    if bt_path.exists():
        bt = json.loads(bt_path.read_text(encoding="utf-8"))
        for entry in bt.get("entries", []):
            if not entry or entry.get("hybrid"):
                continue
            latin = (entry.get("latin") or "").strip()
            if latin:
                all_birds.add(latin)
                if entry.get("in_china"):
                    china_birds.add(latin)
                rk = (entry.get("region_key") or "").strip()
                if rk:
                    region_keys[latin] = rk
                    all_birds.add(rk)

    bio_path = taxon_dir / "txt_emb_bioclip-2.5.json"
    if bio_path.exists():
        bio = json.loads(bio_path.read_text(encoding="utf-8"))
        for item in bio:
            if not isinstance(item, list) or not item:
                continue
            path = item[0]
            if isinstance(path, list) and len(path) >= 7 and path[2] == "Aves":
                genus = str(path[5]).strip()
                sp = str(path[6]).strip()
                toks = sp.split()
                if len(toks) >= 2 and toks[0][0].isupper():
                    sci = f"{toks[0]} {toks[1]}"
                elif toks:
                    sci = f"{genus} {toks[0]}".strip()
                else:
                    sci = genus
                if sci:
                    all_birds.add(sci)

    reg_path = taxon_dir / "bird_regions.json"
    if reg_path.exists():
        reg = json.loads(reg_path.read_text(encoding="utf-8"))
        for sci in reg.keys():
            s = sci.strip()
            if s:
                all_birds.add(s)
                china_birds.add(s)

    return all_birds, china_birds, region_keys


def main() -> int:
    parser = argparse.ArgumentParser(description="构建全球各国鸟种分布 JSON")
    parser.add_argument("--taxon-dir", type=Path, default=Path("data/taxon"))
    parser.add_argument(
        "--output", type=Path, default=Path("data/taxon/bird_countries.json")
    )
    parser.add_argument("--workers", type=int, default=4)
    args = parser.parse_args()

    t0 = time.time()
    print("[1/5] 获取 GBIF 鸟类国家列表...")
    raw_countries = fetch_all_countries()
    print(f"      共 {len(raw_countries)} 个国家/地区代码")

    print("[2/5] 并发拉取各国鸟种 speciesKey...")
    key_to_countries: dict[int, set[str]] = {}
    valid_countries: set[str] = set()
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
        futs = [
            pool.submit(fetch_country_species, code, total)
            for code, total in raw_countries
            if code not in EXCLUDED_CODES
        ]
        done = 0
        for fut in concurrent.futures.as_completed(futs):
            code, keys = fut.result()
            done += 1
            if done % 50 == 0 or done == len(futs):
                print(f"      进度 {done}/{len(futs)}")
            norm_code = "CN" if code in CHINA_MERGE_CODES else code
            if keys:
                valid_countries.add(norm_code)
            for k in keys:
                key_to_countries.setdefault(k, set()).add(norm_code)

    print(
        f"      有效国家/地区 {len(valid_countries)} 个，去重 speciesKey {len(key_to_countries)} 个"
    )

    print("[3/5] 拉取 GBIF Backbone 鸟类拉丁学名表...")
    # 先探总数
    probe = fetch_json(
        f"{GBIF_BASE}/species/search?datasetKey={BACKBONE_DATASET_KEY}"
        f"&highertaxonKey={AVES_TAXON_KEY}&rank=SPECIES&status=ACCEPTED&limit=1"
    )
    total_species = int(probe.get("count", 15000))
    offsets = list(range(0, total_species, 1000))
    key_to_latin: dict[int, str] = {}
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        for page_map in pool.map(fetch_aves_backbone_page, offsets):
            key_to_latin.update(page_map)

    missing_keys = [k for k in key_to_countries.keys() if k not in key_to_latin]
    print(
        f"      Backbone 命中 {len(key_to_countries) - len(missing_keys)}/{len(key_to_countries)}，"
        f"补查剩余 {len(missing_keys)} 个 speciesKey..."
    )
    if missing_keys:
        with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
            for k, name in pool.map(fetch_single_species_name, missing_keys):
                if name:
                    key_to_latin[k] = name

    # 聚合为 latin -> set[country_code]
    species_countries: dict[str, set[str]] = {}
    for k, cset in key_to_countries.items():
        latin = key_to_latin.get(k)
        if not latin:
            continue
        species_countries.setdefault(latin, set()).update(cset)

    print("[4/5] 对齐本地分类器鸟种（同物异名桥接 + 中国名录并入）...")
    local_birds, china_birds, region_keys = load_local_bird_names(args.taxon_dir)
    # 先用 region_key 桥接
    for latin, rk in region_keys.items():
        if latin not in species_countries and rk in species_countries:
            species_countries[latin] = set(species_countries[rk])

    unmatched_local = sorted(b for b in local_birds if b not in species_countries)
    print(
        f"      本地鸟种 {len(local_birds)}，直连命中 {len(local_birds) - len(unmatched_local)}，"
        f"通过 GBIF match 桥接剩余 {len(unmatched_local)} 种..."
    )
    bridged = 0
    if unmatched_local:
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(args.workers, 12)) as pool:
            for latin, sk in pool.map(match_latin_to_species_key, unmatched_local):
                if sk is not None and sk in key_to_countries:
                    species_countries[latin] = set(key_to_countries[sk])
                    bridged += 1
    print(f"      同物异名桥接成功 {bridged}/{len(unmatched_local)}")

    # 确保所有本地中国鸟种均包含 "CN"
    for cb in china_birds:
        species_countries.setdefault(cb, set()).add("CN")
    valid_countries.add("CN")

    # 统计覆盖率
    covered_local = sum(1 for b in local_birds if b in species_countries)
    print(
        f"      最终本地鸟种覆盖率：{covered_local}/{len(local_birds)} "
        f"({covered_local * 100.0 / max(1, len(local_birds)):.1f}%)"
    )

    print(f"[5/5] 写出 {args.output} ...")
    output_obj = {
        "schema": 1,
        "source": "GBIF Aves occurrence facets",
        "countries": sorted(valid_countries),
        "species": {
            latin: sorted(cset)
            for latin, cset in sorted(species_countries.items())
            if cset
        },
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(output_obj, ensure_ascii=False, separators=(",", ":")),
        encoding="utf-8",
    )
    size_kb = args.output.stat().st_size / 1024.0
    print(
        f"完成！共 {len(output_obj['countries'])} 个国家/地区，"
        f"{len(output_obj['species'])} 种鸟，体积 {size_kb:.1f} KiB，耗时 {time.time() - t0:.1f}s"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
