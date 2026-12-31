// Private audiences are explicit endpoint ids, never an "all peers" flag.
const chatAudience = (() => {
  function selectAll(connected, allowlist) {
    const allowed = new Set(allowlist.map((peer) => peer.id));
    return new Set(connected.filter((peer) => peer.private_chat && allowed.has(peer.id)).map((peer) => peer.id));
  }

  function recipients(conversation, selected, self) {
    if (conversation === "new") return Array.from(selected);
    if (conversation === "all" || conversation === "ask") return [];
    return conversation.split(",").filter((id) => id !== self);
  }

  function privateMessage(conversation, selected, self, connected, allowlist) {
    const ids = recipients(conversation, selected, self);
    const eligible = selectAll(connected, allowlist);
    const unavailable = ids.filter((id) => !eligible.has(id));
    return { recipients: ids, unavailable, canSend: ids.length > 0 && unavailable.length === 0 };
  }

  return { selectAll, recipients, privateMessage };
})();
