import { useApi, type Me } from "@/lib/api"

export const useMe = () => useApi<Me>(["me"], "/auth/me")
