import { Link } from "react-router"
import { CopyButton, DefinitionList, PageHeader, Panel } from "@/components/common"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useApi, type Domain, type Page } from "@/lib/api"

function Code({ code }: { code: string }) {
  return (
    <div className="relative">
      <pre className="overflow-x-auto rounded-md border bg-muted/40 p-4 pr-12 font-mono text-xs leading-relaxed">{code}</pre>
      <CopyButton value={code} className="absolute top-2 right-2" label="Copy code" />
    </div>
  )
}

function Snippets({ snippets }: { snippets: Record<string, string> }) {
  const langs = Object.keys(snippets)
  if (langs.length === 1) return <Code code={snippets[langs[0]!]!} />
  return (
    <Tabs defaultValue={langs[0]}>
      <TabsList>
        {langs.map((l) => <TabsTrigger key={l} value={l}>{l}</TabsTrigger>)}
      </TabsList>
      {langs.map((l) => (
        <TabsContent key={l} value={l}><Code code={snippets[l]!} /></TabsContent>
      ))}
    </Tabs>
  )
}

export function QuickstartPage() {
  const base = window.location.origin
  const cfg = useApi<{ smtp: { host: string; starttls_port: number | null; tls_port: number | null } }>(["auth-config"], "/auth/config").data
  const smtp = cfg?.smtp
  const host = smtp?.host || window.location.hostname
  const ports = [smtp?.starttls_port && `${smtp.starttls_port} (STARTTLS)`, smtp?.tls_port && `${smtp.tls_port} (TLS)`].filter(Boolean).join(" or ")
  const domains = useApi<Page<Domain>>(["domains"], "/v1/domains")
  const domain = domains.data?.data.find((d) => d.verified)?.name ?? domains.data?.data[0]?.name ?? "yourdomain.com"
  const from = `hello@${domain}`
  const key = "YOUR_API_KEY"

  const send = {
    curl: `curl ${base}/v1/messages \\
  -H "Authorization: Bearer ${key}" \\
  -H "Content-Type: application/json" \\
  -d '{
    "from": "Acme <${from}>",
    "to": "customer@example.com",
    "subject": "Your order has shipped",
    "text": "Hi Sam, your order is on its way.",
    "html": "<p>Hi Sam, your order is on its way.</p>"
  }'`,
    Python: `import os, requests

resp = requests.post(
    "${base}/v1/messages",
    headers={"Authorization": f"Bearer {os.environ['DAAK_API_KEY']}"},
    json={
        "from": "Acme <${from}>",
        "to": "customer@example.com",
        "subject": "Your order has shipped",
        "text": "Hi Sam, your order is on its way.",
        "html": "<p>Hi Sam, your order is on its way.</p>",
    },
    timeout=10,
)
resp.raise_for_status()
print(resp.json())`,
    Node: `const resp = await fetch("${base}/v1/messages", {
  method: "POST",
  headers: {
    Authorization: \`Bearer \${process.env.DAAK_API_KEY}\`,
    "Content-Type": "application/json",
  },
  body: JSON.stringify({
    from: "Acme <${from}>",
    to: "customer@example.com",
    subject: "Your order has shipped",
    text: "Hi Sam, your order is on its way.",
    html: "<p>Hi Sam, your order is on its way.</p>",
  }),
})
if (!resp.ok) throw new Error((await resp.json()).error)
console.log(await resp.json())`,
  }

  const broadcast = {
    curl: `curl ${base}/v1/broadcasts \\
  -H "Authorization: Bearer ${key}" \\
  -H "Content-Type: application/json" \\
  -H "Idempotency-Key: newsletter-2026-12" \\
  -d '{
    "from": "Acme <${from}>",
    "subject": "December update for {{first_name}}",
    "html": "<p>Hi {{first_name}}, here is what is new.</p>",
    "recipients": [
      { "to": "ann@example.com", "vars": { "first_name": "Ann" } },
      { "to": "raj@example.com", "vars": { "first_name": "Raj" } }
    ]
  }'`,
  }

  const mcp = {
    "Claude Code": `claude mcp add --transport http daak ${base}/mcp \\
  --header "Authorization: Bearer ${key}"`,
    Cursor: `// ~/.cursor/mcp.json
{
  "mcpServers": {
    "daak": {
      "url": "${base}/mcp",
      "headers": { "Authorization": "Bearer ${key}" }
    }
  }
}`,
    "VS Code": `// .vscode/mcp.json
{
  "servers": {
    "daak": {
      "type": "http",
      "url": "${base}/mcp",
      "headers": { "Authorization": "Bearer \${input:daak-key}" }
    }
  },
  "inputs": [{ "type": "promptString", "id": "daak-key", "description": "Daak API key", "password": true }]
}`,
    "Claude.ai and ChatGPT": `${base}/mcp`,
  }

  return (
    <>
      <PageHeader
        title="Quickstart"
        description={<>Send with the HTTP API, plain SMTP or an AI assistant over MCP. Create a key on the <Link to="/api-keys" className="underline underline-offset-4">API keys</Link> page and keep it in an environment variable.</>}
      />
      <div className="grid gap-6">
        <Panel title="Send a message">
          <div className="grid grid-cols-[minmax(0,1fr)] gap-3 p-4">
            <p className="text-sm text-muted-foreground">
              <code className="font-mono text-xs">POST /v1/messages</code> accepts up to 50 recipients across to, cc and bcc. Add <code className="font-mono text-xs">template_id</code> and <code className="font-mono text-xs">vars</code> to send a stored template.
            </p>
            <Snippets snippets={send} />
          </div>
        </Panel>
        <Panel title="Test mode" className="scroll-mt-16">
          <div id="test-mode" className="grid gap-4 p-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] lg:gap-8">
            <p className="text-sm text-muted-foreground">
              Create a key with <span className="font-medium text-foreground">Test key</span> switched on, on the{" "}
              <Link to="/api-keys" className="underline underline-offset-4">API keys</Link> page, and use it exactly like a live key. Sends are
              simulated: nothing leaves Daak and nothing counts against your quota, and it works before your account is approved.
            </p>
            <dl className="grid grid-cols-[minmax(7rem,auto)_1fr] gap-x-4 gap-y-2.5 text-sm">
              <dt className="text-muted-foreground">Any address</dt>
              <dd>Simulates a delivery</dd>
              <dt><code className="font-mono text-xs">bounce@…</code></dt>
              <dd>Simulates a bounce</dd>
              <dt><code className="font-mono text-xs">complain@…</code></dt>
              <dd>Simulates a spam complaint</dd>
              <dt className="text-muted-foreground">In results</dt>
              <dd>Messages and webhook events carry <code className="font-mono text-xs">"test": true</code></dd>
            </dl>
          </div>
        </Panel>
        <Panel title="Send a broadcast" className="scroll-mt-16">
          <div id="broadcast" className="grid grid-cols-[minmax(0,1fr)] gap-3 p-4">
            <p className="text-sm text-muted-foreground">
              One message to up to 100,000 recipients, each with their own variables. Re-sending with the same Idempotency-Key returns the original broadcast instead of sending twice.
            </p>
            <Snippets snippets={broadcast} />
          </div>
        </Panel>
        <Panel title="Connect an AI assistant">
          <div className="grid grid-cols-[minmax(0,1fr)] gap-3 p-4">
            <p className="text-sm text-muted-foreground">
              The MCP server at <code className="font-mono text-xs">{base}/mcp</code> lets an assistant send email, follow delivery and manage domains, templates and suppressions. Desktop and editor apps take an API key. For Claude.ai and ChatGPT, add the URL as a custom connector: you sign in here, approve, and the app gets its own key on the API keys page.
            </p>
            <Snippets snippets={mcp} />
          </div>
        </Panel>
        <div className="grid items-start gap-6 lg:grid-cols-2">
          <Panel title="SMTP settings">
            <div className="p-4">
              {smtp && !ports ? (
                <p className="text-sm text-muted-foreground">SMTP submission isn't enabled on this server. Use the HTTP API, or ask the operator to turn on submission (ports 587 and 465).</p>
              ) : (
              <>
              <DefinitionList
                items={[
                  ["Host", <span className="flex items-center gap-1"><code className="font-mono text-xs">{host}</code><CopyButton value={host} label="Copy host" /></span>],
                  ["Port", ports || "587 (STARTTLS) or 465 (TLS)"],
                  ["Username", "Anything, for example daak"],
                  ["Password", "An API key"],
                ]}
              />
              <p className="mt-4 text-xs text-muted-foreground">The From address must use one of your sending domains. Messages show up under Messages like API sends.</p>
              </>
              )}
            </div>
          </Panel>
          <Panel title="Track what happens">
            <ul className="grid gap-3 p-4 text-sm">
              <li><span className="font-medium">Webhooks.</span> <span className="text-muted-foreground">Get sent, bounced, opened and other events pushed to your server. <Link to="/webhooks" className="underline underline-offset-4">Add an endpoint</Link>.</span></li>
              <li><span className="font-medium">Events feed.</span> <span className="text-muted-foreground">Poll <code className="font-mono text-xs">GET /v1/events?after=</code> to reconcile without webhooks.</span></li>
              <li><span className="font-medium">Message status.</span> <span className="text-muted-foreground"><code className="font-mono text-xs">GET /v1/messages/{"{id}"}</code> returns the state and every delivery attempt.</span></li>
            </ul>
          </Panel>
        </div>
      </div>
    </>
  )
}
