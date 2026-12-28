#!/usr/bin/env python3
"""将中国观鸟记录中心《县级鸟种名录.csv》压缩打包为 Pitta 离线县级少见度资产。

产物：desktop/data/taxon/bird_county_rarity.json.gz（约 890 KB）
结构：
{
  "version": 1,
  "source": "birdreport_1980_2024",
  "species": ["Coturnix japonica", ...],
  "counties": [
    {
      "p": "江西省", "pc": "360000",
      "c": "南昌市", "cc": "360100",
      "d": "新建区", "dc": "360112",
      "r": [[sid, count], ...]
    }
  ]
}
"""
from __future__ import annotations

import argparse
import collections
import csv
import gzip
import json
from pathlib import Path


def build(src_csv: Path, out_gz: Path) -> None:
    species_ids: dict[str, int] = {}
    county_meta: dict[str, tuple[str, str, str, str, str]] = {}
    county_rows: dict[str, dict[int, int]] = collections.defaultdict(dict)

    with src_csv.open("r", encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f)
        for row in reader:
            prov = (row.get("省") or "").strip()
            pc = (row.get("省代码") or "").strip()
            city = (row.get("市") or "").strip()
            cc = (row.get("市代码") or "").strip()
            dist = (row.get("县") or "").strip()
            dc = (row.get("县代码") or "").strip()
            latin = (row.get("鸟种拉丁名") or "").strip()
            cnt_raw = (row.get("记录数") or "0").strip()
            if not latin or pc in ("", "未知") or dc in ("", "未知"):
                continue
            try:
                cnt = int(cnt_raw)
            except ValueError:
                continue
            if cnt <= 0:
                continue
            sid = species_ids.setdefault(latin, len(species_ids))
            county_meta[dc] = (prov, pc, city, cc, dist)
            county_rows[dc][sid] = county_rows[dc].get(sid, 0) + cnt

    species_list = [name for name, _ in sorted(species_ids.items(), key=lambda kv: kv[1])]
    counties = []
    for dc in sorted(county_rows.keys()):
        prov, pc, city, cc, dist = county_meta[dc]
        pairs = sorted(county_rows[dc].items(), key=lambda kv: kv[0])
        counties.append(
            {
                "p": prov,
                "pc": pc,
                "c": city,
                "cc": cc,
                "d": dist,
                "dc": dc,
                "r": [[sid, cnt] for sid, cnt in pairs],
            }
        )

    payload = {
        "version": 1,
        "source": "birdreport_1980_2024",
        "updated_at": "2024-11",
        "species": species_list,
        "counties": counties,
    }
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    out_gz.parent.mkdir(parents=True, exist_ok=True)
    with gzip.open(out_gz, "wb", compresslevel=9) as gz:
        gz.write(raw)

    print(
        f"Built {out_gz} | species={len(species_list)} counties={len(counties)} "
        f"raw={len(raw) / 1024 / 1024:.2f}MB gz={out_gz.stat().st_size / 1024:.1f}KB"
    )


def main() -> None:
    parser = argparse.ArgumentParser(description="Build Pitta county bird rarity asset.")
    parser.add_argument(
        "--src",
        type=Path,
        default=Path(r"G:\Dev\Code\bird_report_import\县级鸟种名录.csv"),
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path(__file__).resolve().parent.parent
        / "desktop"
        / "data"
        / "taxon"
        / "bird_county_rarity.json.gz",
    )
    args = parser.parse_args()
    build(args.src, args.out)


if __name__ == "__main__":
    main()
