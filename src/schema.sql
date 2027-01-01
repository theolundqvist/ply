CREATE TABLE IF NOT EXISTS placements(seq INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS workspace(id INTEGER PRIMARY KEY CHECK(id=1), state TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS agents(
 id TEXT PRIMARY KEY, title TEXT NOT NULL, cwd TEXT NOT NULL, model TEXT NOT NULL, effort TEXT NOT NULL, resolved_effort TEXT,
 parent TEXT, creator TEXT, state TEXT NOT NULL DEFAULT 'idle', status TEXT NOT NULL DEFAULT '',
 title_source TEXT NOT NULL DEFAULT 'manual', attention INTEGER NOT NULL DEFAULT 0,
 source TEXT, external_id TEXT, created INTEGER NOT NULL, updated INTEGER NOT NULL,
 UNIQUE(source,external_id)
);
CREATE INDEX IF NOT EXISTS by_parent ON agents(parent,updated DESC);
CREATE INDEX IF NOT EXISTS running_children ON agents(parent) WHERE source IS NULL AND state='running';
CREATE INDEX IF NOT EXISTS by_creator ON agents(creator,updated DESC);
CREATE INDEX IF NOT EXISTS by_activity ON agents(updated DESC);
CREATE INDEX IF NOT EXISTS agent_title ON agents(title COLLATE NOCASE);
CREATE TABLE IF NOT EXISTS events(
 seq INTEGER PRIMARY KEY, agent TEXT NOT NULL REFERENCES agents(id), kind TEXT NOT NULL, body TEXT NOT NULL,
 data TEXT, time INTEGER NOT NULL, key TEXT UNIQUE
);
CREATE INDEX IF NOT EXISTS transcript ON events(agent,seq);
CREATE INDEX IF NOT EXISTS deliveries ON events(agent,seq) WHERE kind='delivery';
CREATE INDEX IF NOT EXISTS responses ON events(agent,seq) WHERE kind='assistant';
CREATE INDEX IF NOT EXISTS native_sessions ON events(agent,seq) WHERE kind='session';
CREATE INDEX IF NOT EXISTS imported_usage ON events(agent,seq) WHERE kind='import_usage';
-- Keep the projection and predicate in sync with analytics/ranking.rs. Cover
-- windowed reads without copying assistant bodies or attachments into the index.
CREATE INDEX IF NOT EXISTS request_usage ON events(agent,time,kind,
 CASE WHEN kind='usage' THEN data ELSE json_extract(data,'$.usage') END,
 CASE WHEN kind!='usage' THEN json_extract(data,'$.model') END,
 CASE WHEN kind!='usage' THEN json_extract(data,'$.provider') END,
 CASE WHEN kind!='usage' THEN coalesce(json_extract(data,'$.id'),json_extract(data,'$.requestId')) END
) WHERE kind='usage' OR (key IS NOT NULL AND kind IN ('assistant','compaction','import_usage')
 AND (kind!='import_usage' OR key!='i:'||agent||':agy:usage') AND json_valid(data));
CREATE INDEX IF NOT EXISTS completed_streams ON events(agent,seq) WHERE kind IN ('assistant','error','end');
CREATE INDEX IF NOT EXISTS replay_markers ON events(agent,seq) WHERE kind IN ('compaction','reset_boundary','context');
CREATE INDEX IF NOT EXISTS tool_finishes ON events(agent,coalesce(json_extract(data,'$.toolCallId'),json_extract(data,'$.id')),seq) WHERE kind IN ('shell_end','tool_result');
CREATE INDEX IF NOT EXISTS activity ON events(agent,seq) WHERE kind IN ('user','assistant','shell','tool_call','error');
CREATE VIEW IF NOT EXISTS searchable AS SELECT seq,body FROM events WHERE kind IN ('user','assistant','shell','tool_call') AND body<>'';
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(body,content='searchable',content_rowid='seq',tokenize='trigram');
CREATE TRIGGER IF NOT EXISTS index_event AFTER INSERT ON events WHEN new.kind IN ('user','assistant','shell','tool_call') AND new.body<>'' BEGIN
 INSERT INTO search(rowid,body) VALUES(new.seq,new.body);
END;
CREATE TRIGGER IF NOT EXISTS unindex_event AFTER DELETE ON events WHEN old.kind IN ('user','assistant','shell','tool_call') AND old.body<>'' BEGIN
 INSERT INTO search(search,rowid,body) VALUES('delete',old.seq,old.body);
END;
CREATE TRIGGER IF NOT EXISTS reindex_event AFTER UPDATE OF body,kind ON events BEGIN
 INSERT INTO search(search,rowid,body) SELECT 'delete',old.seq,old.body WHERE old.kind IN ('user','assistant','shell','tool_call') AND old.body<>'';
 INSERT INTO search(rowid,body) SELECT new.seq,new.body WHERE new.kind IN ('user','assistant','shell','tool_call') AND new.body<>'';
END;
CREATE TABLE IF NOT EXISTS inbox(seq INTEGER PRIMARY KEY REFERENCES events(seq),agent TEXT NOT NULL,mode TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'pending');
CREATE INDEX IF NOT EXISTS awaiting ON inbox(agent,state,seq);
CREATE INDEX IF NOT EXISTS pending ON inbox(seq) WHERE state='pending';
CREATE VIEW IF NOT EXISTS chat_events AS
 SELECT e.seq,e.agent,coalesce(u.kind,e.kind) kind,coalesce(u.body,e.body) body,
        CASE WHEN u.seq IS NULL THEN e.data ELSE u.data END data,e.time,e.key
 FROM events e LEFT JOIN events u ON u.seq=CASE WHEN e.kind='delivery' THEN json_extract(e.data,'$.seq') END AND u.agent=e.agent
 WHERE e.kind!='user' OR NOT EXISTS(SELECT 1 FROM inbox WHERE seq=e.seq);
CREATE TABLE IF NOT EXISTS revisions(
 revision INTEGER PRIMARY KEY, agent TEXT NOT NULL, seq INTEGER NOT NULL REFERENCES events(seq),
 body TEXT, folded INTEGER NOT NULL, time INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS revision_changes ON revisions(agent,revision);
CREATE INDEX IF NOT EXISTS revision_history ON revisions(seq,revision);
CREATE INDEX IF NOT EXISTS revision_text ON revisions(seq,revision) WHERE body IS NOT NULL;
-- Fold-only revisions inherit the last text, or the original if never rewritten.
CREATE VIEW IF NOT EXISTS desktop_events AS
 SELECT e.seq,e.agent,e.kind,coalesce(r.body,CASE WHEN r.revision IS NOT NULL THEN
          (SELECT body FROM revisions WHERE seq=e.seq AND body IS NOT NULL ORDER BY revision DESC LIMIT 1)
        END,e.body) body,e.data,e.time,e.key,coalesce(r.revision,0) revision,coalesce(r.folded,0) folded
 FROM chat_events e LEFT JOIN revisions r ON r.revision=CASE WHEN e.kind='assistant' THEN
   (SELECT max(revision) FROM revisions WHERE seq=e.seq) END;
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
INSERT OR IGNORE INTO settings SELECT 'clock_after',coalesce(max(seq),0) FROM events;
CREATE TABLE IF NOT EXISTS automations(
 id TEXT PRIMARY KEY, creator TEXT, owner TEXT, target TEXT, cwd TEXT NOT NULL,
 model TEXT NOT NULL, effort TEXT NOT NULL, prompt TEXT NOT NULL, cron TEXT,
 interval_ms INTEGER, next INTEGER, enabled INTEGER NOT NULL DEFAULT 1, last INTEGER, error TEXT
);
CREATE INDEX IF NOT EXISTS due ON automations(next) WHERE enabled=1;
CREATE INDEX IF NOT EXISTS schedules_by_creator ON automations(creator);
CREATE INDEX IF NOT EXISTS schedules_by_owner ON automations(owner);
CREATE INDEX IF NOT EXISTS scheduled_wakes ON automations(target) WHERE enabled=1 AND next IS NOT NULL;
CREATE TABLE IF NOT EXISTS subscriptions(
 owner TEXT NOT NULL, target TEXT NOT NULL, after_seq INTEGER NOT NULL,
 PRIMARY KEY(owner,target)
);
CREATE TABLE IF NOT EXISTS receipts(key TEXT PRIMARY KEY, request TEXT NOT NULL,response TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS import_files(path TEXT PRIMARY KEY,stamp TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS import_refs(ref TEXT PRIMARY KEY,agent TEXT NOT NULL) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS import_aliases ON import_refs(agent);
CREATE TABLE IF NOT EXISTS import_parents(agent TEXT PRIMARY KEY,ref TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS import_moves(agent TEXT PRIMARY KEY,key TEXT NOT NULL UNIQUE,acked INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS import_continuations(root TEXT NOT NULL,agent TEXT NOT NULL,PRIMARY KEY(root,agent)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS import_archives(root TEXT NOT NULL,agent TEXT PRIMARY KEY,depth INTEGER NOT NULL,source TEXT);
CREATE INDEX IF NOT EXISTS archive_tree ON import_archives(root,depth DESC);
CREATE TRIGGER IF NOT EXISTS await_archive BEFORE INSERT ON inbox WHEN EXISTS(SELECT 1 FROM import_archives WHERE agent=new.agent) BEGIN
 SELECT RAISE(ABORT,'Paseo archive pending. Rescan in Import to retry.');
END;
CREATE TABLE IF NOT EXISTS agent_panes(agent TEXT PRIMARY KEY, deadline INTEGER);
CREATE TABLE IF NOT EXISTS background_roots(agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS model_handoffs(
 seq INTEGER PRIMARY KEY AUTOINCREMENT, agent TEXT NOT NULL UNIQUE REFERENCES agents(id) ON DELETE CASCADE,
 target TEXT NOT NULL, effort TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS handoff_edits(
 seq INTEGER PRIMARY KEY, handoff INTEGER NOT NULL REFERENCES model_handoffs(seq) ON DELETE CASCADE,
 data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS context_wakes(
 agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
 after_seq INTEGER NOT NULL, model TEXT NOT NULL, input INTEGER NOT NULL, capacity INTEGER,
 due INTEGER NOT NULL, expires INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS context_due ON context_wakes(due);
CREATE TABLE IF NOT EXISTS idle_edits(
 seq INTEGER PRIMARY KEY, agent TEXT NOT NULL REFERENCES context_wakes(agent) ON DELETE CASCADE,
 data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_prompts(
 agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
 since INTEGER NOT NULL, marker TEXT NOT NULL, header TEXT NOT NULL, tail TEXT NOT NULL,
 files TEXT NOT NULL, original TEXT
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS prompt_updates(
 agent TEXT NOT NULL REFERENCES agent_prompts(agent) ON DELETE CASCADE,
 after_seq INTEGER NOT NULL, time INTEGER NOT NULL, body TEXT NOT NULL,
 PRIMARY KEY(agent,after_seq)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS cockpit_pr(key TEXT PRIMARY KEY,registered INTEGER NOT NULL DEFAULT 0,retry_at INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS cockpit_listeners(key TEXT NOT NULL REFERENCES cockpit_pr(key),agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,state TEXT,PRIMARY KEY(key,agent)) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS ios_devices(
 device TEXT PRIMARY KEY, token TEXT NOT NULL UNIQUE, minutes INTEGER NOT NULL, topic TEXT NOT NULL, automatic INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS ios_waits(
 device TEXT NOT NULL REFERENCES ios_devices(device) ON DELETE CASCADE,
 agent TEXT NOT NULL, end_seq INTEGER NOT NULL, since INTEGER NOT NULL,
 retry INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(device,agent)
);

-- Keep one ping per root, separate from the transcript and read markers.
CREATE TABLE IF NOT EXISTS agent_pings(
 id INTEGER PRIMARY KEY AUTOINCREMENT, agent TEXT NOT NULL UNIQUE REFERENCES agents(id) ON DELETE CASCADE,
 turn INTEGER NOT NULL, head INTEGER NOT NULL, since INTEGER NOT NULL, message TEXT
);
CREATE INDEX IF NOT EXISTS recent_pings ON agent_pings(since);
CREATE VIEW IF NOT EXISTS active_pings AS
 SELECT p.* FROM agent_pings p JOIN agents a ON a.id=p.agent JOIN inbox i ON i.seq=p.turn
 WHERE a.parent IS NULL AND a.state IN ('running','idle') AND i.state IN ('running','done')
 AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=p.agent AND state='pending')
 AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=p.agent AND state IN ('running','done') AND seq>p.head);

-- Independent of the one-per-agent delivery and cooldown record.
CREATE TABLE IF NOT EXISTS ping_inbox(
 id INTEGER PRIMARY KEY, agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 since INTEGER NOT NULL, message TEXT, seen INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS jobs(
    id TEXT PRIMARY KEY, owner TEXT, creator TEXT, command TEXT NOT NULL, cwd TEXT NOT NULL,
    pty INTEGER NOT NULL, detached INTEGER NOT NULL, state TEXT NOT NULL,
    pid INTEGER, code INTEGER, created INTEGER NOT NULL, started INTEGER, ended INTEGER, error TEXT,
    stop_requested INTEGER NOT NULL DEFAULT 0, notified INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS jobs_by_owner ON jobs(owner,created DESC);
CREATE INDEX IF NOT EXISTS jobs_by_creator ON jobs(creator,created DESC);
CREATE INDEX IF NOT EXISTS jobs_by_creation ON jobs(created DESC);
CREATE INDEX IF NOT EXISTS live_jobs ON jobs(state) WHERE state IN ('starting','running');
CREATE INDEX IF NOT EXISTS pending_job_notices ON jobs(notified) WHERE notified=0;

-- Files the user fills in for an agent. Never store what they entered.
CREATE TABLE IF NOT EXISTS file_requests(
 id TEXT PRIMARY KEY, agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE, path TEXT NOT NULL,
 names TEXT NOT NULL, note TEXT NOT NULL, replace INTEGER NOT NULL, created INTEGER NOT NULL,
 state TEXT NOT NULL DEFAULT 'pending', ended INTEGER
);
CREATE INDEX IF NOT EXISTS pending_file_requests ON file_requests(agent) WHERE state='pending';
-- A subagent's request also shows in the chats above it.
CREATE VIEW IF NOT EXISTS file_request_chats AS
 WITH RECURSIVE up(request,chat) AS (
  SELECT r.id,r.agent FROM file_requests r JOIN agents a ON a.id=r.agent
  WHERE r.state='pending' AND a.state NOT IN ('killed','killing')
  UNION SELECT up.request,a.parent FROM up JOIN agents a ON a.id=up.chat WHERE a.parent IS NOT NULL
 ) SELECT request,chat FROM up;
