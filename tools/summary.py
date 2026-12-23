#!/usr/bin/env python3
"""summary.py <SolarOptimizer.log>... [--from SECONDS]

One line per log: the `stats` windows from SECONDS on (default 100, after the scripted route has loaded the
save), as mean frame time, the mean of the windows' 1% lows and the worst frame."""
import re, sys

start = 100.0
args = sys.argv[1:]
if '--from' in args:
    i = args.index('--from'); start = float(args[i + 1]); del args[i:i + 2]
for path in args:
    rows = []
    for line in open(path, errors='replace'):
        m = re.match(r'stats @(\d+)s: [\d.]+ fps \(([\d.]+) ms\), 1% low ([\d.]+) fps, worst ([\d.]+) ms, (\d+) frames', line)
        if m and float(m.group(1)) >= start:
            rows.append([float(x) for x in m.groups()])
    if not rows:
        print(f'{path}: no stats from {start:.0f} s on'); continue
    frames = sum(r[4] for r in rows)
    mean = sum(r[1] * r[4] for r in rows) / frames
    low = sum(1000 / r[2] for r in rows) / len(rows)
    print(f'{path}: {1000 / mean:.1f} fps ({mean:.2f} ms), 1% low {1000 / low:.1f} fps ({low:.2f} ms), '
          f'worst {max(r[3] for r in rows):.0f} ms, {len(rows)} windows')
