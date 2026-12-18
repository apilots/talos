"""Read committed Worker automation definitions and indexed Turn records for E2E."""
import hashlib
import json
from pathlib import Path
import re
import sqlite3


def worker_database(home):
    return Path(home) / 'data/worker/execution.sqlite'


def definition(database, mode, marker):
    field = 'objective' if mode == 'goal' else 'prompt'
    with sqlite3.connect(f'file:{database}?mode=ro', uri=True) as db:
        rows = db.execute("SELECT body, cleared FROM automation_definitions WHERE kind=? AND json_extract(body, ?) LIKE ?",
                          (mode, '$.' + field, '%' + marker + '%')).fetchall()
    assert len(rows) <= 1, f'Duplicate {mode} definition'
    if not rows:
        return None
    body = json.loads(rows[0][0])
    result = {re.sub(r'(?<!^)(?=[A-Z])', '_', key).lower(): value for key, value in body.items()}
    result['cleared_at'] = result['updated_at'] if rows[0][1] else None
    return result


def events(database, session):
    database = Path(database)
    with sqlite3.connect(f'file:{database}?mode=ro', uri=True) as db:
        rows = db.execute('SELECT generation,turn_id,body_offset,body_bytes FROM agent_events WHERE session_id=? ORDER BY event_offset', (session,)).fetchall()
    result = []
    for generation, turn, offset, size in rows:
        path = Path(str(database) + '.history') / f'{hashlib.sha256(session.encode()).hexdigest()}-{generation}.jsonl'
        with path.open('rb') as log:
            log.seek(offset)
            event = json.loads(log.read(size))
        result.append({'turn_id': turn, 'occurred_at': event['occurredAt'], 'payload': event['payload']})
    return result
