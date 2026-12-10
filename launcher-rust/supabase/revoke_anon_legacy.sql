-- Lunarix: закрити анонімний доступ до приватних даних (логіни, email, хеші паролів, HWID).
-- ЗАПУСКАТИ в Supabase → SQL Editor ТІЛЬКИ ПІСЛЯ того, як усі гравці перейдуть на лаунчер 2.3.x
-- (Rust). Старий Python-лаунчер 2.2.x читає `accounts` анонімно і після цього скрипту перестане
-- входити/шукати друзів. Сайт (PR #10) і лаунчер 2.3.x `accounts` вже не читають.
--
-- Скрипт безпечно запускати повторно. Перед запуском зробіть бекап (Database → Backups).

begin;

-- 1) Легасі-таблиця accounts: прибрати будь-який доступ для anon/authenticated.
--    Сервер (service_role) і SECURITY DEFINER-функції працюють як і раніше.
alter table if exists public.accounts enable row level security;
revoke all on table public.accounts from anon, authenticated;
do $$
declare p record;
begin
  for p in select policyname from pg_policies where schemaname = 'public' and tablename = 'accounts'
  loop
    execute format('drop policy %I on public.accounts', p.policyname);
  end loop;
end $$;

-- 2) cloud_configs: приватні рядки (account_metadata, коди підтвердження, перейменування)
--    не видно анонімно. Публічні рядки (конфіги, чат, статуси, косметика, ресурспаки) лишаються.
-- Якщо RLS на cloud_configs був вимкнений, спершу відтворюємо поточну поведінку відкритою
-- політикою, щоб лаунчер і сайт не зламались, і лише потім вмикаємо RLS.
do $$
begin
  if exists (select 1 from pg_class c join pg_namespace n on n.oid = c.relnamespace
             where n.nspname = 'public' and c.relname = 'cloud_configs' and not c.relrowsecurity) then
    execute 'create policy lunarix_legacy_open on public.cloud_configs for all to anon, authenticated using (true) with check (true)';
    execute 'alter table public.cloud_configs enable row level security';
  end if;
end $$;
drop policy if exists lunarix_hide_private_rows on public.cloud_configs;
create policy lunarix_hide_private_rows on public.cloud_configs
  as restrictive
  for select
  to anon, authenticated
  using (
    coalesce(name, '') not in ('account_metadata', 'verification_code', 'rename_request')
    and coalesce(id::text, '') !~ '^(ACC_|CODE_|REN_)'
  );

commit;

-- Перевірка (має повернути 0 рядків / помилку доступу для anon):
--   set role anon; select count(*) from public.accounts; reset role;
--   set role anon; select count(*) from public.cloud_configs where name = 'account_metadata'; reset role;
