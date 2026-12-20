-- A client request key is scoped to the account, even if replayed against another Session.
CREATE INDEX turn_admissions_input_lookup ON turn_admissions(input_id);
