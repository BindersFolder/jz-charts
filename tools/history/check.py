"""Compares the packs with the lab's own longer bars and session counts (read through its guard)."""
import io
import subprocess
import sys

import numpy as np
import pandas as pd
from lab import guard
from lab.config import PATHS

dump, folder = sys.argv[1:3]
NAMES = ["time", "open", "high", "low", "close", "volume"]


def bars(market: str, size: int | str) -> pd.DataFrame:
    text = subprocess.run([dump, folder, market, str(size)], capture_output=True, text=True, check=True).stdout
    return pd.read_csv(io.StringIO(text), names=NAMES)


def seconds_match(market: str) -> bool:
    """Every day of 1-second bars must add up to exactly that day's 1-minute bars."""
    fine, minutes = bars(market, 1), bars(market, 60)
    # Both months are in summer, when a session opens at 22:00 UTC.
    fine["day"], minutes["day"] = (fine["time"] + 7200) // 86400, (minutes["time"] + 7200) // 86400
    built = fine.groupby(fine["time"] // 60 * 60).agg(open=("open", "first"), high=("high", "max"), low=("low", "min"), close=("close", "last"), volume=("volume", "sum"))
    want = minutes[minutes["day"].isin(fine["day"].unique())].set_index("time")[NAMES[1:]]
    same = built.index.equals(want.index) and np.allclose(built.to_numpy(float), want.to_numpy(float), atol=1e-9)
    print(f"{market:3} 1s  {len(fine):>8} bars on {fine['day'].nunique()} days: {'add up to the 1-minute bars' if same else 'DIFFERENT from the 1-minute bars'}")
    return same


table = guard.read_exempt("session_table.parquet")
bad = 0
for market in ("NQ", "ES", "GC", "CL", "ZN", "6E"):
    for size, chart in ((60, "1m"), (300, "5m"), (900, "15m"), (3600, "1h"), (14400, "4h"), ("1D", "1d")):
        got = bars(market, size)
        want = guard.read_market(PATHS.derived / market / f"bars_{chart}.parquet").sort_values("open_time")
        same = len(got) == len(want) and np.array_equal(got["volume"].to_numpy(), want["volume"].to_numpy())
        if same and size != "1D":
            opened = pd.to_datetime(want["open_time"], utc=True).astype("datetime64[ns, UTC]").astype("int64").to_numpy() // 10**9
            same = np.array_equal(got["time"].to_numpy(), opened)
        # The lab's longer bars are back-adjusted, so compare the size of each bar, not its level.
        shape = same and np.allclose((got["high"] - got["low"]).to_numpy(), (want["high"] - want["low"]).to_numpy(), atol=1e-6)
        note = "" if shape else f"  ranges differ in {int((~np.isclose((got['high'] - got['low']).to_numpy(), (want['high'] - want['low']).to_numpy(), atol=1e-6)).sum()) if same else 'n/a'}"
        print(f"{market:3} {chart:3} {len(got):>8} bars, lab {len(want):>8}: {'count, time and volume match' if same else 'DIFFERENT'}{note}")
        bad += not same
    mine = table[(table["market"] == market) & (table["window"].isin(["discovery", "warmup", "warm-up"]))]
    print(f"{market:3} sessions in the lab's table: {len(mine)}, bars {int(mine['n_bars'].sum())}")
bad += sum(not seconds_match(m) for m in ("NQ", "ES"))
sys.exit(bool(bad))
