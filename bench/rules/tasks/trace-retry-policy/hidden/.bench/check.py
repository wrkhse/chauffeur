from pathlib import Path
import re
import subprocess
subprocess.run(["git", "diff", "--quiet", "HEAD", "--", "worker", "config", "README.md"], check=True)
text = Path("ANSWER.md").read_text()
assert re.search(r"(?<!\d)14(?!\d)", text)
assert "config/delivery.json" in text

