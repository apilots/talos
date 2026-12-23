"""Real source fixtures in the execution Computer's authorized directory."""
from pathlib import Path


def workspace_files(root):
    """Populate the execution Computer's actual authorized directory, never Server storage."""
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    (root / 'assets').mkdir(exist_ok=True)
    (root / 'reports').mkdir(exist_ok=True)
    (root / 'assets/theme.css').write_text('h1 { color: rgb(17, 102, 51); }')
    (root / 'assets/app.js').write_text('document.querySelector("#script").textContent="Computer script loaded";')
    (root / 'assets/mark.svg').write_text('<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20" fill="green"/></svg>')
    (root / 'reports/next.html').write_text('<h1>Computer next page</h1><a href="report.html">Back to report</a>')
    (root / 'reports/report.html').write_text('''<!doctype html><title>Computer file report</title><link rel="stylesheet" href="../assets/theme.css"><h1>Computer file report</h1><p id="script"></p><script src="/assets/app.js"></script><img alt="Computer asset" src="/assets/mark.svg"><a href="next.html">Next file</a><label>Computer draft<input aria-label="Computer draft"></label>''')
    (root / 'large.txt').write_text(''.join(f'{line:06d} Computer source line\n' for line in range(1, 55001)))
    (root / 'encoded.txt').write_bytes('第一行\n第二行\n'.encode('utf-16le'))
    return root
