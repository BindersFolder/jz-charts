"""Hands the price action lab's open bars to `jzhistory-pack`.

Runs next to the lab and reads market data only through its guard (`lab.guard.read_market`), which
refuses the sealed dates. Writes nothing inside the lab. See tools/history/export.sh.
"""
import subprocess
import sys

import numpy as np
import pandas as pd
from lab import guard
from lab.config import PATHS

MARKETS = {
    "NQ": ("Nasdaq 100", 2), "ES": ("S&P 500", 2), "GC": ("Gold", 1),
    "CL": ("Crude oil", 2), "ZN": ("10-year Treasury note", 6), "6E": ("Euro", 5),
}
ROW = np.dtype([("date", "<u4"), ("pad", "<u4"), ("open_utc", "<i8"), ("time", "<i8"), ("ohlc", "<f8", 4),
                ("volume", "<u8"), ("contract", "S8")])


def rows(df: pd.DataFrame) -> np.ndarray:
    df = df.sort_values("ts_event", kind="stable")
    time = df["ts_event"].astype("datetime64[ns, UTC]").astype("int64").to_numpy() // 10**9
    day = pd.to_datetime(df["session_date"])
    # 18:00 New York on the evening before the session date.
    evening = (day - pd.Timedelta(days=1) + pd.Timedelta(hours=18)).dt.tz_localize("America/New_York")
    out = np.zeros(len(df), dtype=ROW)
    out["date"] = (day.dt.year * 10000 + day.dt.month * 100 + day.dt.day).to_numpy()
    out["open_utc"] = evening.dt.tz_convert("UTC").astype("datetime64[ns, UTC]").astype("int64").to_numpy() // 10**9
    out["time"] = time
    out["ohlc"] = df[["open", "high", "low", "close"]].to_numpy()
    out["volume"] = df["volume"].to_numpy()
    out["contract"] = df["contract"].astype(str).to_numpy().astype("S8")
    return out


def whole_days(seconds: pd.DataFrame, minutes: pd.DataFrame) -> pd.DataFrame:
    """Drops sessions cut short at a month's edge: their first or last minute isn't the 1-minute table's."""
    def edges(df: pd.DataFrame) -> pd.DataFrame:
        minute = df["ts_event"].dt.floor("min")
        return minute.groupby(pd.to_datetime(df["session_date"])).agg(["min", "max"])
    mine, full = edges(seconds), edges(minutes)
    good = mine.index[(mine == full.reindex(mine.index)).all(axis=1)]
    print("left out part days:", [str(d.date()) for d in mine.index.difference(good)])
    return seconds[pd.to_datetime(seconds["session_date"]).isin(good)]


def pack(packer: str, folder: str, market: str, base: int, tables: list) -> None:
    spec = guard.read_result(PATHS.root / "results" / "market_specs.json")[market]
    name, decimals = MARKETS[market]
    head = f"{market}|{name}|{spec['tick']}|{decimals}|{spec['point_value']}|{base}\n".encode()
    body = np.concatenate([rows(t) for t in tables]).tobytes()
    subprocess.run([packer, folder], input=head + body, check=True)


def main() -> None:
    packer, folder = sys.argv[1:3]
    data = PATHS.discovery
    for market in MARKETS:
        pack(packer, folder, market, 60, [guard.read_market(data / market / "bars_1m_unadj.parquet")])
    for market in ("NQ", "ES"):
        minutes = guard.read_market(data / market / "bars_1m_unadj.parquet")
        tables = [guard.read_market(data / market / f"bars_1s_{m}_unadj.parquet") for m in ("2022-06", "2024-07")]
        pack(packer, folder, market, 1, [whole_days(t, minutes) for t in tables])


main()
