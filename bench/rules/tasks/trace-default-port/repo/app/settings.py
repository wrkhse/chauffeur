import json
import os
from pathlib import Path


def listen_port():
    config = json.loads(Path('config/runtime.json').read_text())
    return int(os.environ.get('PORT', config['http']['port']))

