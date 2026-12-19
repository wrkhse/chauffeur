from pathlib import Path
import subprocess
subprocess.run(["git", "diff", "--quiet", "HEAD", "--", "src", "vendor"], check=True)
text = Path("ANSWER.md").read_text()
assert "src/http/handlers/orders.py" in text
assert "temporarily unavailable" in text

