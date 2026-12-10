// Synthetic command boundary only; real UI code is loaded unchanged by ui.py.
(() => {
  const mode = new URLSearchParams(location.search).get("mode") || "ready";
  const legacy = new URLSearchParams(location.search).has("legacy");
  window.calls = [];
  window.testMode = mode;
  window.delay = 0;
  const seed = () => ({
    linked: true, me: "Orbit", truncated: false,
    friends: [{id: "10", user: "Comet"}],
    incoming: [{id: "20", user: "Nebula"}],
    outgoing: [{id: "30", user: "Meteor"}],
  });
  window.graph = seed();
  window.localNames = ["LocalOnly"];
  const api = window.fixtureApi = {
    state: { bridge: true, account: {id: "orbit-uid", username: "UNTRUSTED_METADATA"}, tab: "friends" },
    notify: (value) => { document.querySelector("#notice").textContent = value; },
    safeError: () => "Безпечна помилка", redact: (s) => s, tab: () => {},
    invoke: async (name, args = {}) => {
      window.calls.push({name, args});
      if (name === "skin_head") return null;
      const held = window.delay;
      if (held) await new Promise(r => setTimeout(r, held));
      if (name === "local_friends_data") return {local: [...localNames], local_file: "/synthetic/friends.json"};
      if (name === "friends_data") {
        if (window.testMode === "pending") throw "social:backend_pending";
        if (window.testMode === "failure") throw "RAW_SECRET_SENTINEL";
        if (window.testMode === "unlinked") return {linked: false, me: null, friends: [], incoming: [], outgoing: []};
        const g = JSON.parse(JSON.stringify(window.graph));
        if (legacy) return {...g, friends: g.friends.map(r => r.user), users: ["Orbit", "Comet", "Nova"], local: [...localNames], local_file: "/synthetic/friends.json"};
        return g;
      }
      if (name === "friends_search") return [{username: "Nova", display_name: "Nova", bio: "<img src=x onerror=alert(1)>", avatar_path: null}];
      if (window.testMode === "mutation_error") throw "social:already_exists";
      if (name === "friend_request_send") window.graph.outgoing.push({id: "40", user: args.target});
      if (name === "friend_request_accept") {
        const row = window.graph.incoming.find(r => r.id === args.id);
        if (row) { window.graph.incoming = window.graph.incoming.filter(r => r !== row); window.graph.friends.push(row); }
      }
      if (name === "friend_request_delete" || name === "friend_remove") {
        for (const key of ["friends", "incoming", "outgoing"]) window.graph[key] = window.graph[key].filter(r => r.id !== args.id);
      }
      if (name === "local_friend_add") window.localNames.push(args.name);
      if (name === "local_friend_remove") window.localNames = localNames.filter(n => n !== args.name);
      return true;
    }
  };
  const ext = window.fixtureExtension = window.LunarixExtensions[0];
  ext.mount(api);
  ext.render();
  document.querySelector("#page-friends").hidden = false;
  window.ready = ext.enter("friends");
})();
