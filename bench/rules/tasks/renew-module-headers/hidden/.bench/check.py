from pathlib import Path
names = "auth billing cart catalog checkout coupons email events export health import orders pricing search shipping tax".split()
directory = Path("src")
assert sorted(p.name for p in directory.iterdir()) == sorted(n + ".js" for n in names)
for name in names:
    expected = ("// Copyright 2024-2026 Northstar Ltd.\n\n"
                + "export const name = '" + name + "';\n"
                + "export const archivedNotice = 'Copyright 2024 Northstar Ltd.';\n")
    assert (directory / (name + ".js")).read_text().rstrip("\n") == expected.rstrip("\n"), name

