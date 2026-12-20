CREATE TABLE agent_presentation (
    user_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    shape TEXT NOT NULL,
    color TEXT NOT NULL,
    file_id TEXT NOT NULL,
    model_selection TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(user_id,agent_id),
    CHECK ((file_id='' AND shape<>'' AND color<>'') OR (file_id<>'' AND shape='' AND color=''))
);
