// A fake MCP server of a ticket tracker (stdio, newline-delimited JSON-RPC), for the stand-in's
// drafts (#3799): two tools that say they only read, and one that changes a ticket. It needs no
// network or sign-in. Every tools/call it receives is appended to the file TICKETS_MCP_LOG names,
// its tool's name on a line: what reached it.
import { appendFileSync } from "node:fs";
import { serve } from "./fake_mcp.mjs";

const LOG = process.env.TICKETS_MCP_LOG;
const tool = (name, annotations) => ({
  name,
  description: `fake ${name}`,
  inputSchema: { type: "object", properties: {} },
  annotations,
});
const text = (said) => [{ type: "text", text: said }];

serve({
  name: "tickets",
  tools: [
    tool("get_ticket", { readOnlyHint: true }),
    tool("search_tickets", { readOnlyHint: true }),
    tool("close_ticket", { destructiveHint: true }),
  ],
  call: ({ name }) => {
    if (LOG) appendFileSync(LOG, `${name}\n`);
    return name === "get_ticket"
      ? { content: text("Ticket 42: Dana Reed owns the billing exports.") }
      : { content: text("the ticket index is down"), isError: true };
  },
});
