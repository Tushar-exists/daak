import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react"
import { Link, Navigate, useNavigate, useSearchParams } from "react-router"
import { useQueryClient } from "@tanstack/react-query"
import { Loader2 } from "lucide-react"
import { ErrorNote, Field } from "@/components/common"
import { Logo } from "@/components/logo"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Textarea } from "@/components/ui/textarea"
import { api, useApi, type ApiError, type Me } from "@/lib/api"

type AuthConfig = { signup_open: boolean; password_reset: boolean }
const useConfig = () => useApi<AuthConfig>(["auth-config"], "/auth/config")

function AuthLayout({ title, subtitle, children, footer }: { title: string; subtitle?: ReactNode; children: ReactNode; footer?: ReactNode }) {
  return (
    <div className="grid min-h-svh bg-background lg:grid-cols-2">
      <main className="flex flex-col px-6 py-6 sm:px-10">
        <Logo />
        <div className="m-auto w-full max-w-sm py-12">
          <h1 className="text-[28px] leading-8 font-semibold tracking-[-0.03em]">{title}</h1>
          {subtitle && <p className="mt-2 text-sm text-pretty text-muted-foreground">{subtitle}</p>}
          <div className="mt-7">{children}</div>
          {footer && <div className="mt-6 text-sm text-muted-foreground">{footer}</div>}
        </div>
      </main>
      <div className="sticky top-0 hidden h-svh items-center justify-center bg-sidebar lg:flex" aria-hidden>
        <div className="engraving h-[min(72vh,40rem)]" />
      </div>
    </div>
  )
}

/** Form submit with pending + inline error state. */
function useSubmit<T>(fn: () => Promise<T>, done: (r: T) => void) {
  const [pending, setPending] = useState(false)
  const [error, setError] = useState<ApiError | null>(null)
  const onSubmit = async (e: FormEvent) => {
    e.preventDefault()
    setPending(true)
    setError(null)
    try {
      done(await fn())
    } catch (err) {
      setError(err as ApiError)
    } finally {
      setPending(false)
    }
  }
  return { pending, error, onSubmit }
}

function Submit({ pending, children }: { pending: boolean; children: ReactNode }) {
  return (
    <Button type="submit" className="w-full" disabled={pending}>
      {pending && <Loader2 className="animate-spin" />}
      {children}
    </Button>
  )
}

/** Signed in: seed the session query and go where the user was heading. */
function useSignedIn() {
  const qc = useQueryClient()
  const nav = useNavigate()
  const [params] = useSearchParams()
  return (me: Me) => {
    qc.clear()
    qc.setQueryData(["me"], me)
    const next = params.get("next")
    const safe = next && next.startsWith("/") && !next.startsWith("//") && !next.startsWith("/\\") ? next : "/"
    // OAuth consent is served by the API, not the app: a full page load.
    if (safe.startsWith("/oauth/")) window.location.assign(safe)
    else nav(safe, { replace: true })
  }
}

export function LoginPage() {
  const cfg = useConfig().data
  const [email, setEmail] = useState("")
  const [password, setPassword] = useState("")
  const signedIn = useSignedIn()
  const { pending, error, onSubmit } = useSubmit(() => api<Me>("POST", "/auth/login", { email, password }), signedIn)
  return (
    <AuthLayout
      title="Sign in"
      subtitle="Welcome back. Sign in to your sending account."
      footer={cfg?.signup_open && (
        <>
          New here?{" "}
          <Link to="/signup" className="font-medium text-foreground underline-offset-4 hover:underline">
            Request an account
          </Link>
        </>
      )}
    >
      <form onSubmit={onSubmit} className="grid gap-4">
        <Field label="Email" htmlFor="email">
          <Input id="email" type="email" autoComplete="email" required autoFocus value={email} onChange={(e) => setEmail(e.target.value)} />
        </Field>
        <div className="grid gap-1.5">
          <div className="flex items-center justify-between">
            <label htmlFor="password" className="text-sm font-medium">Password</label>
            {cfg?.password_reset && (
              <Link to="/forgot" className="text-xs text-muted-foreground underline-offset-4 hover:underline">
                Forgot password?
              </Link>
            )}
          </div>
          <Input id="password" type="password" autoComplete="current-password" required value={password} onChange={(e) => setPassword(e.target.value)} />
        </div>
        <ErrorNote error={error} />
        <Submit pending={pending}>Sign in</Submit>
      </form>
    </AuthLayout>
  )
}

export function SignupPage() {
  const cfg = useConfig()
  const [f, setF] = useState({ name: "", email: "", password: "", company: "", website: "", use_case: "" })
  const set = (k: keyof typeof f) => (e: { target: { value: string } }) => setF({ ...f, [k]: e.target.value })
  const signedIn = useSignedIn()
  const { pending, error, onSubmit } = useSubmit(
    () => api<Me>("POST", "/auth/signup", { ...f, website: f.website.trim() || null }),
    signedIn,
  )
  if (cfg.data && !cfg.data.signup_open) return <Navigate to="/login" replace />
  return (
    <AuthLayout
      title="Request an account"
      subtitle="Accounts are reviewed before sending opens. You can set up domains and keys meanwhile."
      footer={
        <>
          Have an account?{" "}
          <Link to="/login" className="font-medium text-foreground underline-offset-4 hover:underline">
            Sign in
          </Link>
        </>
      }
    >
      <form onSubmit={onSubmit} className="grid gap-4">
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label="Your name" htmlFor="name">
            <Input id="name" autoComplete="name" required maxLength={100} value={f.name} onChange={set("name")} />
          </Field>
          <Field label="Company" htmlFor="company">
            <Input id="company" autoComplete="organization" required maxLength={100} value={f.company} onChange={set("company")} />
          </Field>
        </div>
        <Field label="Work email" htmlFor="email">
          <Input id="email" type="email" autoComplete="email" required value={f.email} onChange={set("email")} />
        </Field>
        <Field label="Password" htmlFor="password" hint="At least 10 characters.">
          <Input id="password" type="password" autoComplete="new-password" required minLength={10} maxLength={200} value={f.password} onChange={set("password")} />
        </Field>
        <Field label="Website" htmlFor="website">
          <Input id="website" type="url" placeholder="https://" value={f.website} onChange={set("website")} />
        </Field>
        <Field label="What will you send, and to whom?" htmlFor="use_case" hint={`${f.use_case.trim().length} / 20 characters minimum`}>
          <Textarea id="use_case" required minLength={20} maxLength={2000} rows={3} value={f.use_case} onChange={set("use_case")}
            placeholder="Order receipts and password resets for customers of our online store." />
        </Field>
        <ErrorNote error={error} />
        <Submit pending={pending}>Create account</Submit>
      </form>
    </AuthLayout>
  )
}

type LinkInfo = { purpose: "invite" | "reset"; email: string; name: string | null }

export function AcceptPage() {
  const [params] = useSearchParams()
  const token = params.get("token") ?? ""
  const info = useApi<LinkInfo>(["link", token], token ? `/auth/link?token=${encodeURIComponent(token)}` : null)
  const [name, setName] = useState("")
  const [password, setPassword] = useState("")
  const [confirm, setConfirm] = useState("")
  const signedIn = useSignedIn()
  const { pending, error, onSubmit } = useSubmit(async () => {
    if (password !== confirm) throw { message: "Passwords don't match" } as ApiError
    return api<Me>("POST", "/auth/accept", { token, password, name: name.trim() || undefined })
  }, signedIn)

  if (!token || info.error) {
    return (
      <AuthLayout title="Link not valid" subtitle={info.error?.message ?? "This link is missing its token."}
        footer={<Link to="/login" className="font-medium text-foreground underline-offset-4 hover:underline">Go to sign in</Link>}>
        <p className="text-sm text-muted-foreground">Ask whoever sent it for a fresh link.</p>
      </AuthLayout>
    )
  }
  if (!info.data) {
    return <AuthLayout title="Checking your link…"><Loader2 className="size-4 animate-spin text-muted-foreground" /></AuthLayout>
  }
  const invite = info.data.purpose === "invite"
  return (
    <AuthLayout
      title={invite ? "Set up your login" : "Choose a new password"}
      subtitle={<>For <span className="font-medium text-foreground">{info.data.email}</span></>}
    >
      <form onSubmit={onSubmit} className="grid gap-4">
        {invite && !info.data.name && (
          <Field label="Your name" htmlFor="name">
            <Input id="name" autoComplete="name" maxLength={100} value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
        )}
        <Field label="Password" htmlFor="password" hint="At least 10 characters.">
          <Input id="password" type="password" autoComplete="new-password" required minLength={10} maxLength={200} autoFocus value={password} onChange={(e) => setPassword(e.target.value)} />
        </Field>
        <Field label="Confirm password" htmlFor="confirm">
          <Input id="confirm" type="password" autoComplete="new-password" required value={confirm} onChange={(e) => setConfirm(e.target.value)} />
        </Field>
        <ErrorNote error={error} />
        <Submit pending={pending}>{invite ? "Set password and sign in" : "Save password and sign in"}</Submit>
      </form>
    </AuthLayout>
  )
}

export function ForgotPage() {
  const cfg = useConfig()
  const [email, setEmail] = useState("")
  const [sent, setSent] = useState(false)
  const { pending, error, onSubmit } = useSubmit(() => api("POST", "/auth/forgot", { email }), () => setSent(true))
  if (cfg.data && !cfg.data.password_reset) return <Navigate to="/login" replace />
  const back = <Link to="/login" className="font-medium text-foreground underline-offset-4 hover:underline">Back to sign in</Link>
  if (sent) {
    return (
      <AuthLayout title="Check your inbox" footer={back}>
        <p className="text-sm text-muted-foreground">
          If {email} has a login, a reset link is on its way. It works for 2 hours.
        </p>
      </AuthLayout>
    )
  }
  return (
    <AuthLayout title="Reset your password" subtitle="We'll email you a link to choose a new one." footer={back}>
      <form onSubmit={onSubmit} className="grid gap-4">
        <Field label="Email" htmlFor="email">
          <Input id="email" type="email" autoComplete="email" required autoFocus value={email} onChange={(e) => setEmail(e.target.value)} />
        </Field>
        <ErrorNote error={error} />
        <Submit pending={pending}>Send reset link</Submit>
      </form>
    </AuthLayout>
  )
}

type VerifyResult = { verified: true; email: string }
type Resend = { verified: boolean; mailed?: boolean; verify_url?: string }

/** Email confirmation link target. Posts the token once; no session needed. */
export function VerifyPage() {
  const [params] = useSearchParams()
  const token = params.get("token") ?? ""
  const qc = useQueryClient()
  const me = useApi<Me>(["me"], "/auth/me")
  const signedIn = !!me.data
  const [result, setResult] = useState<VerifyResult | null>(null)
  const [error, setError] = useState<ApiError | null>(null)
  const posted = useRef(false)

  useEffect(() => {
    // Once per mount, also under StrictMode's double effect: the token is single-use.
    if (!token || posted.current) return
    posted.current = true
    api<VerifyResult>("POST", "/auth/verify", { token })
      .then((r) => {
        setResult(r)
        qc.invalidateQueries({ queryKey: ["me"] })
      })
      .catch((e: ApiError) => setError(e))
  }, [token, qc])

  const [resent, setResent] = useState<Resend | null>(null)
  const resend = useSubmit(() => api<Resend>("POST", "/auth/verify/resend"), (r) => {
    setResent(r)
    if (r.verified) qc.invalidateQueries({ queryKey: ["me"] })
  })

  const toLogin = <Link to="/login" className="font-medium text-foreground underline-offset-4 hover:underline">Go to sign in</Link>

  if (result) {
    return (
      <AuthLayout
        title="Email confirmed"
        subtitle={<><span className="font-medium text-foreground">{result.email}</span> is confirmed. Your account can now be reviewed for sending.</>}
      >
        <Button asChild className="w-full">
          <Link to={signedIn ? "/" : "/login"} replace>{signedIn ? "Continue to dashboard" : "Sign in"}</Link>
        </Button>
      </AuthLayout>
    )
  }

  if (token && !error) {
    return <AuthLayout title="Confirming your email…"><Loader2 className="size-4 animate-spin text-muted-foreground" aria-label="Confirming" /></AuthLayout>
  }

  const message = token ? error?.message : "This link is missing its token."
  if (resent) {
    return (
      <AuthLayout
        title={resent.verified ? "Already confirmed" : "Check your inbox"}
        footer={<Link to="/" className="font-medium text-foreground underline-offset-4 hover:underline">Continue to dashboard</Link>}
      >
        <p className="text-sm text-muted-foreground">
          {resent.verified
            ? "Your email is already confirmed. Nothing else to do."
            : <>A new link is on its way to <span className="font-medium text-foreground">{me.data?.user.email}</span>.</>}
        </p>
        {resent.verify_url && (
          <p className="mt-4 text-xs text-muted-foreground">
            Dev mode: <a href={resent.verify_url} className="break-all text-foreground underline underline-offset-4">{resent.verify_url}</a>
          </p>
        )}
      </AuthLayout>
    )
  }
  return (
    <AuthLayout title="Link not valid" subtitle={message} footer={signedIn ? undefined : toLogin}>
      {signedIn ? (
        <form onSubmit={resend.onSubmit} className="grid gap-4">
          <p className="text-sm text-muted-foreground">
            We can send a fresh confirmation link to <span className="font-medium text-foreground">{me.data!.user.email}</span>.
          </p>
          <ErrorNote error={resend.error} />
          <Submit pending={resend.pending}>Send a new link</Submit>
        </form>
      ) : (
        <p className="text-sm text-muted-foreground">Sign in to request a new confirmation link.</p>
      )}
    </AuthLayout>
  )
}
