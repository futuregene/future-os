CREATE TABLE IF NOT EXISTS council_controls(
    work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
    version INTEGER NOT NULL DEFAULT 1,
    mode TEXT NOT NULL DEFAULT 'delegate' CHECK(mode IN ('delegate','decisions','lead')),
    paused INTEGER NOT NULL DEFAULT 0, stop TEXT CHECK(stop IN ('requested','unknown'))
);
CREATE TABLE IF NOT EXISTS council_control_events(
    seq INTEGER PRIMARY KEY,work TEXT NOT NULL REFERENCES council_entries(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,at_ms INTEGER NOT NULL,body TEXT
);
CREATE INDEX IF NOT EXISTS council_control_log ON council_control_events(work,seq);
CREATE TABLE IF NOT EXISTS council_notes(
    work TEXT PRIMARY KEY REFERENCES council_controls(work) ON DELETE CASCADE,
    request TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, body TEXT NOT NULL, at_ms INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('waiting','sending','blocked','unknown')),
    environment TEXT NOT NULL, binding TEXT NOT NULL, project_rev INTEGER, policy_rev INTEGER NOT NULL,
    acknowledged INTEGER NOT NULL DEFAULT 0, checked INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS council_notes_due ON council_notes(state,checked);
CREATE TRIGGER IF NOT EXISTS council_controls_changed AFTER UPDATE OF version ON council_controls BEGIN
    UPDATE council_page_epoch SET token=hex(randomblob(16));
END;
CREATE TRIGGER IF NOT EXISTS council_notes_changed AFTER UPDATE OF state ON council_notes WHEN NEW.state<>OLD.state BEGIN
    UPDATE council_controls SET version=version+1 WHERE work=NEW.work;
END;
CREATE TRIGGER IF NOT EXISTS council_notes_off AFTER UPDATE OF enabled ON council_settings WHEN NEW.enabled=0 BEGIN
    UPDATE council_notes SET state='blocked' WHERE state='waiting';
END;
CREATE TRIGGER IF NOT EXISTS council_notes_move AFTER UPDATE ON council_memberships BEGIN
    UPDATE council_notes SET state='blocked' WHERE state='waiting' AND work IN
      (SELECT id FROM council_entries WHERE session_id=OLD.session_id);
END;
CREATE TRIGGER IF NOT EXISTS council_notes_remove AFTER DELETE ON council_memberships BEGIN
    UPDATE council_notes SET state='blocked' WHERE state='waiting' AND work IN
      (SELECT id FROM council_entries WHERE session_id=OLD.session_id);
END;
CREATE TRIGGER IF NOT EXISTS council_notes_paused AFTER UPDATE OF paused ON council_projects WHEN NEW.paused=1 BEGIN
    UPDATE council_notes SET state='blocked' WHERE state='waiting' AND work IN
      (SELECT id FROM council_entries WHERE project_id=NEW.id);
END;
CREATE TRIGGER IF NOT EXISTS council_notes_limit AFTER INSERT ON council_attention_phases BEGIN
    UPDATE council_notes SET state='blocked' WHERE state='waiting' AND work IN
      (SELECT e.id FROM council_entries e JOIN council_handoffs h ON e.id=h.work WHERE e.project_id=NEW.project_id AND h.phase=NEW.phase);
END;
CREATE TRIGGER IF NOT EXISTS council_notes_relimit AFTER UPDATE ON council_attention_phases BEGIN
    UPDATE council_notes SET state='blocked' WHERE state='waiting' AND work IN
      (SELECT e.id FROM council_entries e JOIN council_handoffs h ON e.id=h.work WHERE e.project_id=NEW.project_id AND h.phase=NEW.phase);
END;
