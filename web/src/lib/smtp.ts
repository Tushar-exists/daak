/**
 * What a receiving server's status code means, in words. Codes are RFC 3463 (and the IANA registry);
 * only meanings the standard fixes are listed, anything else falls back to its class.
 */
const EXACT: Record<string, string> = {
  "1.1": "This address doesn't exist. Check it for typos; mailing it again hurts your reputation.",
  "1.2": "The recipient's domain doesn't accept mail.",
  "1.10": "The recipient's domain says it accepts no mail at all.",
  "2.1": "The mailbox exists but isn't accepting mail right now.",
  "2.2": "The recipient's mailbox is full.",
  "2.3": "The message is larger than this mailbox allows.",
  "3.4": "The message is larger than this server allows.",
  "4.1": "The receiving server didn't answer.",
  "4.2": "The connection dropped partway through.",
  "4.7": "Delivery kept failing until time ran out.",
  "7.1": "The receiving server refused this message under its own policy.",
  "7.20": "The message has no DKIM signature that passes.",
  "7.23": "The message failed the SPF check.",
  "7.25": "The sending IP has no matching reverse DNS.",
  "7.26": "The message failed the checks that prove who sent it (SPF, DKIM or DMARC).",
}
const SUBJECT: Record<string, string> = {
  "1": "There's a problem with the recipient's address.",
  "2": "There's a problem with the recipient's mailbox.",
  "3": "The recipient's mail system couldn't take the message.",
  "4": "There was a network or routing problem on the way.",
  "5": "The two servers couldn't agree on the conversation.",
  "6": "The server objected to the message's content or format.",
  "7": "The receiving server refused the message for security or policy reasons.",
}

export function explain(code: string | null, smtp: number | null): string | null {
  const m = code?.match(/^([245])\.(\d{1,3})\.(\d{1,3})$/)
  if (m?.[1] === "2" || (!m && smtp && smtp < 400)) return null
  const temporary = m ? m[1] === "4" : !!smtp && smtp < 500
  const why = m ? (EXACT[`${m[2]}.${m[3]}`] ?? SUBJECT[m[2]!]) : undefined
  if (!why && !smtp) return null
  return [why ?? (temporary ? "The receiving server asked us to try later." : "The receiving server refused the message."), temporary && "Daak retries on its own."].filter(Boolean).join(" ")
}
