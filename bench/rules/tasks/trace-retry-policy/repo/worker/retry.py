import json
from pathlib import Path


def retry_delay(failures):
    policy = json.loads(Path('config/delivery.json').read_text())
    return min(policy['base_seconds'] * 2 ** (failures - 1), policy['max_seconds'])

