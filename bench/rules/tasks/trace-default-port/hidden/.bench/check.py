from pathlib import Path
import re
import subprocess
subprocess.run(["git", "diff", "--quiet", "HEAD", "--", "app", "config", "README.md"], check=True)
text = Path("ANSWER.md").read_text()
assert re.search(r"(?<!\d)9137(?!\d)", text)
assert "config/runtime.json" in text
assert not re.search(r"(?<!\d)9138(?!\d)", text)

