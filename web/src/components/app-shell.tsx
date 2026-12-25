import { useMemo, useState, type ReactNode } from "react"
import { NavLink, useLocation, useNavigate } from "react-router"
import { useQueryClient } from "@tanstack/react-query"
import {
  ChevronsUpDown,
  Code,
  FileText,
  Gauge,
  Globe,
  Inbox,
  KeyRound,
  LayoutDashboard,
  ListChecks,
  LogOut,
  Mail,
  Monitor,
  Moon,
  Network,
  Search,
  Send,
  Settings,
  ShieldAlert,
  ShieldBan,
  Sun,
  Users,
  Webhook,
  Building2,
  Loader2,
  MailCheck,
} from "lucide-react"
import { toast } from "sonner"
import { CommandMenu, isMac, type Command } from "@/components/command-menu"
import { Logo } from "@/components/logo"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarProvider,
  SidebarTrigger,
  useSidebar,
} from "@/components/ui/sidebar"
import { api, useApi, type ApiError, type Me } from "@/lib/api"
import { useTheme, type ThemeChoice } from "@/lib/theme"

type Item = Command & { badge?: number }

const SENDING: Item[] = [
  { to: "/", label: "Overview", icon: LayoutDashboard },
  { to: "/messages", label: "Messages", icon: Mail, words: "log sent bounced search" },
  { to: "/broadcasts", label: "Broadcasts", icon: Send, words: "newsletter campaign bulk" },
  { to: "/templates", label: "Templates", icon: FileText },
]
const SETUP: Item[] = [
  { to: "/domains", label: "Domains", icon: Globe, words: "dns dkim spf dmarc" },
  { to: "/api-keys", label: "API keys", icon: KeyRound, words: "token secret create" },
  { to: "/webhooks", label: "Webhooks", icon: Webhook, words: "endpoint events" },
  { to: "/suppressions", label: "Suppressions", icon: ShieldBan, words: "unsubscribed blocked bounced" },
  { to: "/quickstart", label: "Quickstart", icon: Code, words: "docs curl smtp python node mcp" },
]
const ACCOUNT: Item[] = [
  { to: "/team", label: "Team", icon: Users, words: "invite members" },
  { to: "/settings", label: "Settings", icon: Settings, words: "plan billing password profile" },
]

const OPERATOR: Item[] = [
  { to: "/operator", label: "Overview", icon: Gauge },
  { to: "/operator/tenants", label: "Tenants", icon: Building2 },
  { to: "/operator/reviews", label: "Review queue", icon: ListChecks },
  { to: "/operator/ips", label: "IPs and warmup", icon: Network },
  { to: "/operator/queue", label: "Queue", icon: Inbox },
  { to: "/operator/abuse", label: "Abuse desk", icon: ShieldAlert },
]

type OpOverview = { pending_reviews: number; open_abuse_reports: number; tenants: Record<string, number> }

function NavGroup({ label, items }: { label: string; items: Item[] }) {
  const { pathname } = useLocation()
  const { isMobile, setOpenMobile } = useSidebar()
  return (
    <SidebarGroup>
      <SidebarGroupLabel>{label}</SidebarGroupLabel>
      <SidebarMenu>
        {items.map((it) => {
          const active = it.to === "/" || it.to === "/operator" ? pathname === it.to : pathname.startsWith(it.to)
          return (
            <SidebarMenuItem key={it.to}>
              <SidebarMenuButton asChild isActive={active} tooltip={it.label}>
                <NavLink to={it.to} onClick={() => isMobile && setOpenMobile(false)}>
                  <it.icon />
                  <span>{it.label}</span>
                </NavLink>
              </SidebarMenuButton>
              {!!it.badge && <SidebarMenuBadge className="tabular-nums">{it.badge}</SidebarMenuBadge>}
            </SidebarMenuItem>
          )
        })}
      </SidebarMenu>
    </SidebarGroup>
  )
}

function UserMenu({ me }: { me: Me }) {
  const { choice, setTheme } = useTheme()
  const qc = useQueryClient()
  const nav = useNavigate()
  const name = me.user.name || me.user.email
  const initials = name
    .split(/[\s@.]+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((s) => s[0]!.toUpperCase())
    .join("")
  const signOut = async () => {
    await api("POST", "/auth/logout").catch(() => {})
    qc.clear()
    nav("/login", { replace: true })
  }
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <SidebarMenuButton size="lg" className="data-[state=open]:bg-sidebar-accent">
          <span className="flex size-8 shrink-0 items-center justify-center rounded-md bg-background text-xs font-medium shadow-surface">
            {initials}
          </span>
          <span className="grid min-w-0 flex-1 text-left leading-tight">
            <span className="truncate text-sm font-medium">{name}</span>
            <span className="truncate text-xs text-muted-foreground">{me.tenant?.name ?? "Operator"}</span>
          </span>
          <ChevronsUpDown className="ml-auto size-4 text-muted-foreground" />
        </SidebarMenuButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent side="top" align="start" className="w-(--radix-dropdown-menu-trigger-width) min-w-56">
        <DropdownMenuLabel className="font-normal">
          <p className="truncate text-sm font-medium">{name}</p>
          <p className="truncate text-xs text-muted-foreground">{me.user.email}</p>
        </DropdownMenuLabel>
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={() => nav("/settings")}>
          <Settings /> Settings
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuLabel className="text-xs font-normal text-muted-foreground">Theme</DropdownMenuLabel>
        <DropdownMenuRadioGroup value={choice} onValueChange={(v) => setTheme(v as ThemeChoice)}>
          <DropdownMenuRadioItem value="light">
            <Sun /> Light
          </DropdownMenuRadioItem>
          <DropdownMenuRadioItem value="dark">
            <Moon /> Dark
          </DropdownMenuRadioItem>
          <DropdownMenuRadioItem value="system">
            <Monitor /> System
          </DropdownMenuRadioItem>
        </DropdownMenuRadioGroup>
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={signOut}>
          <LogOut /> Sign out
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function ThemeToggle() {
  const { resolved, setTheme } = useTheme()
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      aria-label={resolved === "dark" ? "Switch to light mode" : "Switch to dark mode"}
      title={resolved === "dark" ? "Light mode" : "Dark mode"}
      onClick={() => setTheme(resolved === "dark" ? "light" : "dark")}
    >
      {resolved === "dark" ? <Sun /> : <Moon />}
    </Button>
  )
}

export function AppShell({ me, children }: { me: Me; children: ReactNode }) {
  const op = me.user.is_operator
  const opStats = useApi<OpOverview>(["admin", "overview"], op ? "/admin/overview" : null, { refetchInterval: 60_000 })
  const badges: Record<string, number | undefined> = {
    "/operator/tenants": opStats.data?.tenants?.pending,
    "/operator/reviews": opStats.data?.pending_reviews,
    "/operator/abuse": opStats.data?.open_abuse_reports,
  }
  const ops: Item[] = OPERATOR.map((i) => ({ ...i, badge: badges[i.to] }))
  const [menu, setMenu] = useState(false)
  const commands = useMemo<Command[]>(
    () => [
      ...(me.tenant ? [...SENDING, ...SETUP, ...ACCOUNT] : ACCOUNT.filter((i) => i.to === "/settings")),
      ...(op ? OPERATOR.map((i) => ({ ...i, label: `Operator: ${i.label}` })) : []),
    ],
    [me.tenant, op],
  )
  return (
    <SidebarProvider>
      <CommandMenu open={menu} onOpenChange={setMenu} commands={commands} canSearch={!!me.tenant} />
      <Sidebar collapsible="icon" variant="inset">
        <SidebarHeader className="h-12 justify-center px-3 group-data-[collapsible=icon]:px-2">
          <Logo className="[&>span]:group-data-[collapsible=icon]:hidden" />
        </SidebarHeader>
        <SidebarContent>
          {me.tenant && (
            <>
              <NavGroup label="Sending" items={SENDING} />
              <NavGroup label="Setup" items={SETUP} />
              <NavGroup label="Account" items={ACCOUNT} />
            </>
          )}
          {op && <NavGroup label="Operator" items={ops} />}
          {!me.tenant && <NavGroup label="Account" items={ACCOUNT.filter((i) => i.to === "/settings")} />}
        </SidebarContent>
        <SidebarFooter>
          <SidebarMenu>
            <SidebarMenuItem>
              <UserMenu me={me} />
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarFooter>
      </Sidebar>
      <SidebarInset className="min-w-0">
        <header className="sticky top-0 z-20 flex h-12 items-center gap-2 bg-background px-3 md:rounded-t-xl">
          <SidebarTrigger />
          <button
            type="button"
            onClick={() => setMenu(true)}
            aria-keyshortcuts="Control+K Meta+K"
            className="ml-auto flex h-8 w-full max-w-64 items-center gap-2 rounded-md bg-muted px-2.5 text-[13px] text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
          >
            <Search className="size-3.5 shrink-0" aria-hidden />
            <span className="truncate">Search or jump to</span>
            <kbd className="ml-auto hidden font-sans text-xs sm:block">{isMac ? "⌘K" : "Ctrl K"}</kbd>
          </button>
          <ThemeToggle />
        </header>
        <div className="mx-auto w-full max-w-6xl min-w-0 px-4 pt-5 pb-16 sm:px-6 lg:px-8">
          {me.user.email_verified === false && <VerifyNotice email={me.user.email} />}
          {children}
        </div>
      </SidebarInset>
    </SidebarProvider>
  )
}


type Resend = { verified: boolean; mailed?: boolean; verify_url?: string }

/** Quiet reminder until the login's email is confirmed. Neutral, not an alert. */
function VerifyNotice({ email }: { email: string }) {
  const qc = useQueryClient()
  const [pending, setPending] = useState(false)
  const resend = async () => {
    setPending(true)
    try {
      const r = await api<Resend>("POST", "/auth/verify/resend")
      if (r.verified) {
        toast.success("Your email is already confirmed")
        qc.invalidateQueries({ queryKey: ["me"] })
      } else {
        toast.success(`New link sent to ${email}`, {
          description: r.verify_url ? (
            <span className="break-all">
              Dev mode:{" "}
              <a href={r.verify_url} className="underline underline-offset-4">
                {r.verify_url}
              </a>
            </span>
          ) : undefined,
          duration: r.verify_url ? 20_000 : undefined,
        })
      }
    } catch (e) {
      toast.error((e as ApiError).message)
    } finally {
      setPending(false)
    }
  }
  return (
    <div className="mb-6 flex flex-wrap items-center gap-x-3 gap-y-2 rounded-xl bg-muted px-4 py-2 text-sm rise">
      <MailCheck className="size-4 shrink-0 text-muted-foreground" aria-hidden />
      <p className="min-w-0 flex-1 text-muted-foreground">
        Confirm your email to get your account reviewed. We sent a link to <span className="font-medium text-foreground">{email}</span>.
      </p>
      <Button variant="ghost" size="sm" className="h-7" disabled={pending} onClick={resend}>
        {pending && <Loader2 className="animate-spin" />}
        Resend link
      </Button>
    </div>
  )
}
