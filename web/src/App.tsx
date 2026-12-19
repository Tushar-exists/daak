import { Navigate, Route, Routes, useLocation } from "react-router"
import { Loader2 } from "lucide-react"
import { AppShell } from "@/components/app-shell"
import { useMe } from "@/lib/me"
import { AcceptPage, ForgotPage, LoginPage, SignupPage, VerifyPage } from "@/pages/auth"
import { OverviewPage } from "@/pages/overview"
import { MessagesPage } from "@/pages/messages"
import { BroadcastDetailPage, BroadcastsPage } from "@/pages/broadcasts"
import { TemplateEditorPage, TemplatesPage } from "@/pages/templates"
import { DomainDetailPage, DomainsPage } from "@/pages/domains"
import { ApiKeysPage } from "@/pages/api-keys"
import { WebhooksPage } from "@/pages/webhooks"
import { SuppressionsPage } from "@/pages/suppressions"
import { TeamPage } from "@/pages/team"
import { SettingsPage } from "@/pages/settings"
import { QuickstartPage } from "@/pages/quickstart"
import { AdminOverviewPage } from "@/pages/admin/overview"
import { TenantsPage } from "@/pages/admin/tenants"
import { ReviewsPage } from "@/pages/admin/reviews"
import { IpsPage } from "@/pages/admin/ips"
import { QueuePage } from "@/pages/admin/queue"
import { AbusePage } from "@/pages/admin/abuse"

function Splash() {
  return (
    <div className="flex h-svh items-center justify-center">
      <Loader2 className="size-4 animate-spin text-muted-foreground" aria-label="Loading" />
    </div>
  )
}

/** Signed-in area: tenant screens need a tenant, operator screens need is_operator. */
function Private() {
  const { data: me, isPending, error } = useMe()
  const loc = useLocation()
  if (isPending) return <Splash />
  if (error || !me) {
    const next = loc.pathname + loc.search
    return <Navigate to={next === "/" ? "/login" : `/login?next=${encodeURIComponent(next)}`} replace />
  }
  const tenant = !!me.tenant
  const op = me.user.is_operator
  const home = tenant ? <OverviewPage /> : op ? <Navigate to="/operator" replace /> : <NoAccount />
  const t = (el: React.ReactNode) => (tenant ? el : <Navigate to="/" replace />)
  const o = (el: React.ReactNode) => (op ? el : <Navigate to="/" replace />)
  return (
    <AppShell me={me}>
      <Routes>
        <Route index element={home} />
        <Route path="messages" element={t(<MessagesPage />)} />
        <Route path="broadcasts" element={t(<BroadcastsPage />)} />
        <Route path="broadcasts/:id" element={t(<BroadcastDetailPage />)} />
        <Route path="templates" element={t(<TemplatesPage />)} />
        <Route path="templates/:id" element={t(<TemplateEditorPage />)} />
        <Route path="domains" element={t(<DomainsPage />)} />
        <Route path="domains/:id" element={t(<DomainDetailPage />)} />
        <Route path="api-keys" element={t(<ApiKeysPage />)} />
        <Route path="webhooks" element={t(<WebhooksPage />)} />
        <Route path="suppressions" element={t(<SuppressionsPage />)} />
        <Route path="team" element={t(<TeamPage />)} />
        <Route path="quickstart" element={t(<QuickstartPage />)} />
        <Route path="settings" element={<SettingsPage />} />
        <Route path="operator" element={o(<AdminOverviewPage />)} />
        <Route path="operator/tenants" element={o(<TenantsPage />)} />
        <Route path="operator/reviews" element={o(<ReviewsPage />)} />
        <Route path="operator/ips" element={o(<IpsPage />)} />
        <Route path="operator/queue" element={o(<QueuePage />)} />
        <Route path="operator/abuse" element={o(<AbusePage />)} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Routes>
    </AppShell>
  )
}

function NoAccount() {
  return (
    <div className="mx-auto max-w-md py-24 text-center">
      <p className="text-sm font-medium">This login has no sending account</p>
      <p className="mt-1 text-sm text-muted-foreground">Ask the account owner to invite you again.</p>
    </div>
  )
}

export default function App() {
  return (
    <Routes>
      <Route path="/login" element={<LoginPage />} />
      <Route path="/signup" element={<SignupPage />} />
      <Route path="/accept" element={<AcceptPage />} />
      <Route path="/forgot" element={<ForgotPage />} />
      <Route path="/verify" element={<VerifyPage />} />
      <Route path="/*" element={<Private />} />
    </Routes>
  )
}
