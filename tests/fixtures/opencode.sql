CREATE TABLE session_v2(id TEXT, title TEXT, time_created INTEGER);
CREATE TABLE session_message(id TEXT, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, data TEXT);
CREATE TABLE session_part(message_id TEXT, ordinal INTEGER, type TEXT, data TEXT);
INSERT INTO session_v2 VALUES('ses_snapshot','OpenCode snapshot',1);
INSERT INTO session_message VALUES('u','ses_snapshot','user',1,1798362000000,'{"text":"List files"}');
INSERT INTO session_message VALUES('a','ses_snapshot','assistant',2,1798362001000,'{"finish":"stop","model":{"id":"fixture-model","variant":"max"},"content":[]}');
INSERT INTO session_part VALUES('a',0,'tool','{"name":"ls","state":{"status":"completed"}}');
INSERT INTO session_part VALUES('a',1,'text','{"text":"Two files"}');
