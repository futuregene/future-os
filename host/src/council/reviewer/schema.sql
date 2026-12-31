-- Separate from Decider, workflow suggestions, and OS tool authorization.
CREATE TABLE IF NOT EXISTS council_review_policy(
    id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('off','draft','auto')), project TEXT NOT NULL,
    model TEXT NOT NULL, daily_limit INTEGER NOT NULL, learn INTEGER NOT NULL,
    day INTEGER NOT NULL, spent INTEGER NOT NULL);
INSERT OR IGNORE INTO council_review_policy VALUES(1,1,'off','','',5,0,0,0);

-- Bind automatic model selection to this grant only, not to the account.
CREATE TABLE IF NOT EXISTS council_review_managed(revision INTEGER PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS council_review_unmanage AFTER UPDATE OF revision ON council_review_policy BEGIN
    DELETE FROM council_review_managed;
END;

-- Only explicit new submissions can enroll, never an answer or old history.
CREATE TABLE IF NOT EXISTS council_review_enrolled(
    work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
    project TEXT NOT NULL REFERENCES council_projects(id) ON DELETE CASCADE,
    session TEXT NOT NULL REFERENCES council_memberships(session_id) ON DELETE CASCADE,
    revision INTEGER NOT NULL, delegated INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS council_reviews(
    id TEXT PRIMARY KEY, work TEXT NOT NULL UNIQUE REFERENCES council_review_enrolled(work) ON DELETE CASCADE,
    question TEXT NOT NULL UNIQUE, title TEXT NOT NULL, model TEXT NOT NULL,
    state TEXT NOT NULL, updated INTEGER NOT NULL, category TEXT, selected TEXT, label TEXT, reason TEXT,
    feedback TEXT, request TEXT UNIQUE, automatic INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS council_reviews_recent ON council_reviews(updated);
CREATE TABLE IF NOT EXISTS council_review_votes(
    request TEXT PRIMARY KEY REFERENCES council_receipts(request_id) ON DELETE CASCADE,
    work TEXT NOT NULL REFERENCES council_review_enrolled(work) ON DELETE CASCADE,
    question TEXT NOT NULL, category TEXT NOT NULL, selected TEXT NOT NULL);

CREATE TRIGGER IF NOT EXISTS council_review_off AFTER UPDATE OF enabled ON council_settings WHEN NEW.enabled=0 BEGIN
    UPDATE council_review_policy SET mode='off',revision=revision+1,project='',model='',learn=0;
    DELETE FROM council_review_enrolled;
    DELETE FROM council_review_habits;
END;
CREATE TRIGGER IF NOT EXISTS council_review_changed AFTER UPDATE OF revision ON council_review_policy BEGIN
    UPDATE council_reviews SET state='stopped' WHERE state IN ('checking','queued','draft','sending');
    DELETE FROM council_review_votes;
END;
CREATE TRIGGER IF NOT EXISTS council_review_removed AFTER DELETE ON council_projects WHEN OLD.id=(SELECT project FROM council_review_policy) BEGIN
    UPDATE council_review_policy SET mode='off',revision=revision+1,project='',model='',learn=0;
END;
CREATE TRIGGER IF NOT EXISTS council_review_reassigned AFTER UPDATE ON council_memberships WHEN OLD.project_id<>NEW.project_id BEGIN
    DELETE FROM council_review_enrolled WHERE session=OLD.session_id;
END;
CREATE TRIGGER IF NOT EXISTS council_review_pause AFTER UPDATE OF paused,participation ON council_projects
    WHEN NEW.paused=1 OR OLD.participation<>NEW.participation BEGIN
    UPDATE council_reviews SET state='stopped' WHERE state IN ('checking','queued','draft','sending') AND work IN
       (SELECT work FROM council_review_enrolled WHERE project=NEW.id);
    DELETE FROM council_review_enrolled WHERE project=NEW.id AND work NOT IN (SELECT work FROM council_reviews);
END;
CREATE TRIGGER IF NOT EXISTS council_review_defer AFTER INSERT ON council_attention_snoozes BEGIN
    UPDATE council_reviews SET state='stopped' WHERE question=NEW.question_id AND state IN ('checking','queued','draft','sending');
END;
CREATE TRIGGER IF NOT EXISTS council_review_page AFTER UPDATE OF state ON council_reviews BEGIN
    UPDATE council_page_epoch SET token=hex(randomblob(16));
END;
CREATE TRIGGER IF NOT EXISTS council_review_forget AFTER DELETE ON council_reviews BEGIN
    UPDATE council_page_epoch SET token=hex(randomblob(16));
END;

-- A phase that stops being delegated invalidates the queue permanently. A
-- subsequent change back cannot resurrect the old permission.
CREATE TRIGGER IF NOT EXISTS council_review_phase_insert AFTER INSERT ON council_attention_phases BEGIN
    UPDATE council_reviews SET state='stopped' WHERE state IN ('checking','queued','draft','sending') AND work IN
        (SELECT e.work FROM council_review_enrolled e JOIN council_handoffs h USING(work) WHERE e.project=NEW.project_id AND h.phase=NEW.phase);
    UPDATE council_review_enrolled SET delegated=0 WHERE project=NEW.project_id AND work IN
        (SELECT work FROM council_handoffs WHERE phase=NEW.phase);
END;
CREATE TRIGGER IF NOT EXISTS council_review_phase_update AFTER UPDATE OF participation ON council_attention_phases
WHEN OLD.participation<>NEW.participation BEGIN
    UPDATE council_reviews SET state='stopped' WHERE state IN ('checking','queued','draft','sending') AND work IN
        (SELECT e.work FROM council_review_enrolled e JOIN council_handoffs h USING(work) WHERE e.project=NEW.project_id AND h.phase=NEW.phase);
    UPDATE council_review_enrolled SET delegated=0 WHERE project=NEW.project_id AND work IN
        (SELECT work FROM council_handoffs WHERE phase=NEW.phase);
END;

-- Optional capabilities are separate from the old display-only policy. An
-- existing opt-in never acquires execution privileges during an upgrade.
CREATE TABLE IF NOT EXISTS council_review_execute (
    revision INTEGER PRIMARY KEY);
-- An empty legacy project is never a wildcard. Only a matching explicit
-- grant covers other projects. Every enrollment still names a real project.
CREATE TABLE IF NOT EXISTS council_review_global (
    revision INTEGER PRIMARY KEY);
CREATE VIEW IF NOT EXISTS council_review_scope AS
    SELECT j.id AS project, p.revision, p.mode, p.model, p.learn,
           p.revision IN (SELECT revision FROM council_review_execute) AS execution,
           p.project='' AS is_global
      FROM council_review_policy p JOIN council_projects j
        ON p.project=j.id OR (p.project='' AND p.revision IN (SELECT revision FROM council_review_global)
            AND j.participation IN ('delegate','decisions'))
     WHERE p.mode<>'off' AND j.paused=0 AND j.id<>'';

-- A local comparison bit is not a learned preference. It has no choice text
-- or ID and counts only once the manual answer is definitively accepted.
CREATE TABLE IF NOT EXISTS council_review_shadow (
    review TEXT PRIMARY KEY REFERENCES council_reviews(id) ON DELETE CASCADE,
    agreed INTEGER NOT NULL CHECK(agreed IN (0,1)));
CREATE TRIGGER IF NOT EXISTS council_review_clear_scope AFTER UPDATE OF revision ON council_review_policy BEGIN
    DELETE FROM council_review_global;
    DELETE FROM council_review_shadow;
END;
CREATE TABLE IF NOT EXISTS council_review_grants (
    work TEXT PRIMARY KEY REFERENCES council_review_enrolled(work) ON DELETE CASCADE,
    environment TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS council_review_drop_execute AFTER UPDATE OF revision ON council_review_policy BEGIN
    DELETE FROM council_review_execute;
END;

-- A new revision must explicitly opt in to broader *advice*. A topic supplied
-- by the critic is never written to council_reviews.category, the exact-card
-- authorization and learning boundary. Even a downgraded host sees NULL there.
CREATE TABLE IF NOT EXISTS council_review_semantic(revision INTEGER PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS council_review_drop_semantic AFTER UPDATE OF revision ON council_review_policy BEGIN
    DELETE FROM council_review_semantic;
END;
CREATE TABLE IF NOT EXISTS council_review_advice(
    review TEXT PRIMARY KEY REFERENCES council_reviews(id) ON DELETE CASCADE,
    topic TEXT CHECK(topic IN ('length','layout','order','format','prototype')));

-- Explicit limits are not learned examples. They remain in force until the
-- user resets them or removes the project, regardless of the review model.
CREATE TABLE IF NOT EXISTS council_review_ask(
    project TEXT NOT NULL REFERENCES council_projects(id) ON DELETE CASCADE,
    category TEXT NOT NULL CHECK(category IN ('length','layout','order','format','prototype')),
    PRIMARY KEY(project,category));
