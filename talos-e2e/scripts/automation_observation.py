"""Read committed automation definitions and indexed Turn records for E2E."""
import hashlib
import json
from pathlib import Path
import re
import sqlite3


def worker_database(home):
    return Path(home) / 'data/talos.db'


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
        rows = db.execute('SELECT generation,turn_id,body_offset,body_bytes FROM execution_events WHERE session_id=? ORDER BY event_offset', (session,)).fetchall()
    result = []
    for generation, turn, offset, size in rows:
        path = database.parent / 'history' / f'{hashlib.sha256(session.encode()).hexdigest()}-{generation}.jsonl'
        with path.open('rb') as log:
            log.seek(offset)
            event = json.loads(log.read(size))
        result.append({'turn_id': turn, 'occurred_at': event['occurredAt'], 'payload': event['payload']})
    return result


def session_display(database, session):
    """Inspect the current generation of a fresh, unforked TUI session."""
    if not session or not database.exists():
        return {}
    with sqlite3.connect(f'file:{database}?mode=ro', uri=True) as db:
        db.execute('BEGIN')
        row = db.execute("""
            SELECT d.generation, d.settings, d.initial_statistics, COALESCE(
                NULLIF(d.title, ''),
                (SELECT json_extract(result_json,'$.outcome.title') FROM session_title_results t
                 WHERE t.session_id=d.session_key AND t.generation=d.generation
                   AND json_extract(result_json,'$.outcome.type')='generated' ORDER BY t.rowid LIMIT 1),
                'Untitled Session')
            FROM sessions d WHERE d.session_key=? AND d.retired=0
        """, (session,)).fetchone()
        if not row:
            return {}
        generation, settings, initial, title = row
        turns = db.execute("""
            SELECT json_extract(e.settlement_json,'$.metrics.usage.total_tokens'),
                   EXISTS(SELECT 1 FROM execution_events u WHERE u.session_id=e.session_id
                          AND u.generation=e.generation AND u.turn_id=e.turn_id
                          AND u.message_role='user' AND u.event_offset<e.event_offset)
            FROM execution_events e WHERE e.session_id=? AND e.generation=?
              AND e.event_kind='turnCompleted' AND json_extract(e.settlement_json,'$.type')='finished'
        """, (session, generation)).fetchall()

    config = json.loads(settings) if settings else {}
    stats = json.loads(initial) if initial else {}
    model_selection = config.get('model_selection')
    if isinstance(model_selection, dict) and isinstance(model_selection.get('modelRef'), dict):
        model_selection = {
            **model_selection['modelRef'],
            **{k: v for k, v in model_selection.items() if k != 'modelRef'},
        }
    initial_tokens = (stats.get('tokens') or {})
    initial_total = initial_tokens.get('total_tokens', initial_tokens.get('totalTokens', 0))
    return dict(
        session_id=session,
        title=title,
        model_selection=model_selection,
        current_directory=config.get('current_directory'),
        environment=config.get('environment'),
        permission_mode=config.get('permission_mode'),
        message_count=sum(2 for _, user in turns if user) if turns else stats.get('message_count', 0),
        usage={'tokens': {'total_tokens': sum(n for n, _ in turns if n is not None) if turns else initial_total}},
    )


if __name__ == '__main__':
    import sys

    snapshot = session_display(worker_database(sys.argv[1]), sys.argv[2])
    if len(sys.argv) == 4:
        Path(sys.argv[3]).write_text(json.dumps(snapshot, indent=2), encoding='utf-8')
    print(json.dumps(snapshot))
