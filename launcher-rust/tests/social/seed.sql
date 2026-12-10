-- Synthetic identities are explicitly owner-bound, never inferred from names.
create table public.friend_requests (
  id bigint generated always as identity primary key,
  sender text not null, receiver text not null,
  status text not null default 'pending', created_at timestamptz not null default now()
);
