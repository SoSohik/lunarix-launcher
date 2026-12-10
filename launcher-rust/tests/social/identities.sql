insert into auth.users(id, email, raw_user_meta_data) values
 ('10000000-0000-0000-0000-000000000001', 'orbit@example.invalid', '{"username":"UNTRUSTED_ORBIT"}'),
 ('10000000-0000-0000-0000-000000000002', 'comet@example.invalid', '{"username":"UNTRUSTED_COMET"}');
insert into lunarix_private.community_identities(user_id, nickname) values
 ('10000000-0000-0000-0000-000000000001', 'Orbit'),
 ('10000000-0000-0000-0000-000000000002', 'Comet');
