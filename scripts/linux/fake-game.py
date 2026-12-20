#!/usr/bin/env python3
"""A stand-in for Path of Exile 2 when testing LazyPoe2 on Linux without the game.

An X11 (XWayland) window titled "Path of Exile 2" that, like the game, puts an item's text on the
clipboard when it gets Ctrl+C. It also lists the keys it receives, to check that LazyPoe2's own
shortcut keys don't leak into the game.

    python3 scripts/linux/fake-game.py
"""

import tkinter as tk

ITEM = """Item Class: Rings
Rarity: Rare
Dusk Loop
Sapphire Ring
--------
Requires: Level 52
--------
Item Level: 79
--------
{ Implicit Modifier }
+24(20-30)% to Cold Resistance (implicit)
--------
{ Prefix Modifier "Hale" (Tier: 6) — Life }
+53(40-59) to maximum Life
{ Prefix Modifier "Glowing" (Tier: 4) — Mana }
+61(55-69) to maximum Mana
{ Suffix Modifier "of the Lightning" (Tier: 5) — Elemental, Lightning, Resistance }
+27(26-30)% to Lightning Resistance
"""

root = tk.Tk()
root.title("Path of Exile 2")
root.geometry("1280x720")
log = tk.Text(root, bg="#111", fg="#ddd", font=("monospace", 12))
log.pack(fill="both", expand=True)
log.insert("end", "Fake Path of Exile 2. Hover anywhere and press the mod check shortcut.\n\n")


def copy(_event=None):
    root.clipboard_clear()
    root.clipboard_append(ITEM)
    log.insert("end", "Ctrl+C: item text copied\n")
    print("Ctrl+C: item text copied", flush=True)
    log.see("end")
    return "break"


def key(event):
    log.insert("end", f"key: {event.keysym} state={event.state:#x}\n")
    print(f"key: {event.keysym} state={event.state:#x}", flush=True)
    log.see("end")
    return "break"


root.bind_all("<Control-c>", copy)
root.bind_all("<KeyPress>", key)
root.mainloop()
