// Real website adapter, imported from the reviewed site checkout supplied by the runner.
import assert from 'node:assert/strict'
import { pathToFileURL } from 'node:url'
import { createClient } from '@supabase/supabase-js'

const { createSupabaseSocial } = await import(pathToFileURL(process.env.SITE_SOCIAL_SOURCE!).href)
const sb = createClient(process.env.FIXTURE_URL!, 'fixture-public', {
  auth: { persistSession: false, autoRefreshToken: false, detectSessionInUrl: false },
})
const { error } = await sb.auth.setSession({
  access_token: process.env.FIXTURE_SITE_TOKEN!, refresh_token: 'fixture-site-refresh',
})
assert.equal(error, null)
const api = createSupabaseSocial(sb)
const view = await api.socialOverview()
assert.equal(view.me, 'Comet')
const edge = view.requests.find((r: { sender: string; receiver: string }) => r.sender === 'Orbit' || r.receiver === 'Orbit')
switch (process.argv[2]) {
  case 'accept':
    assert.equal(edge?.status, 'pending')
    assert.equal(edge?.receiver, 'Comet')
    await api.acceptFriendRequest(edge.id)
    break
  case 'remove':
    assert.equal(edge?.status, 'accepted')
    await api.deleteFriendRequest(edge.id)
    break
  case 'send':
    assert.equal(view.requests.length, 0)
    await api.sendFriendRequest('Orbit')
    break
  case 'friend':
    assert.equal(edge?.status, 'accepted')
    break
  case 'incoming':
    assert.equal(edge?.status, 'pending')
    assert.equal(edge?.receiver, 'Comet')
    break
  case 'empty':
    assert.equal(view.requests.length, 0)
    break
  default: throw new Error('Unknown fixture action')
}
console.log(JSON.stringify({ ok: true, client: 'real site createSupabaseSocial', step: process.argv[2] }))
