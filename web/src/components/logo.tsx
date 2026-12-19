/** The Daak mark (an Indian pillar post box) and wordmark. Brand files live in site/brand. */
export function Logo({ className = "" }: { className?: string }) {
  return (
    <span className={`inline-flex items-center gap-2 ${className}`}>
      <svg viewBox="0 0 32 32" className="size-6 shrink-0" aria-hidden>
        <rect width="32" height="32" rx="8" fill="#c8371d" />
        <path d="M10.5 25V13.5a5.5 5.5 0 0 1 11 0V25z" fill="#fff" />
        <rect x="10.5" y="13.4" width="11" height="1.5" fill="#c8371d" />
        <rect x="13" y="17.2" width="6" height="1.6" rx=".8" fill="#c8371d" />
        <rect x="9" y="24.4" width="14" height="2.4" rx="1" fill="#fff" />
      </svg>
      <span className="text-sm font-semibold tracking-tight">Daak</span>
    </span>
  )
}
