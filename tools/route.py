#!/usr/bin/env python3
"""route.py <pad file> <route file>

Plays a scripted controller for the test rig: the mod's xinput proxy reads the pad file when
SOLAROPT_FAKE_PAD names it. A route is lines of

    seconds  buttons  [lx ly rx ry lt rt]

held for that long. Buttons are names joined by + (A B X Y LB RB LS RS START BACK UP DOWN LEFT RIGHT) or -
for none; sticks are -1..1, triggers 0..1. A line `loop` repeats everything after it until the script is
stopped. `#` starts a comment.
"""
import os, sys, time

BUTTONS = dict(UP=0x1, DOWN=0x2, LEFT=0x4, RIGHT=0x8, START=0x10, BACK=0x20, LS=0x40, RS=0x80,
               LB=0x100, RB=0x200, A=0x1000, B=0x2000, X=0x4000, Y=0x8000)


def state(fields):
    buttons = 0 if fields[0] == '-' else sum(BUTTONS[b] for b in fields[0].upper().split('+'))
    v = [float(x) for x in fields[1:]] + [0.0] * 6
    sticks = [round(max(-1.0, min(1.0, x)) * 32767) for x in v[:4]]
    triggers = [round(max(0.0, min(1.0, x)) * 255) for x in v[4:6]]
    return '%x %d %d %d %d %d %d\n' % (buttons, *sticks, *triggers)


def write(path, text):
    tmp = path + '.tmp'
    with open(tmp, 'w') as f:
        f.write(text)
    os.replace(tmp, path)


def main():
    pad, route = sys.argv[1], sys.argv[2]
    steps, loop_from = [], None
    for line in open(route):
        fields = line.split('#')[0].split()
        if not fields:
            continue
        if fields[0] == 'loop':
            loop_from = len(steps)
            continue
        steps.append((float(fields[0]), state(fields[1:])))
    i = 0
    try:
        while i < len(steps):
            seconds, text = steps[i]
            write(pad, text)
            time.sleep(seconds)
            i += 1
            if i == len(steps) and loop_from is not None and loop_from < len(steps):
                i = loop_from
    finally:
        write(pad, state(['-']))


if __name__ == '__main__':
    main()
