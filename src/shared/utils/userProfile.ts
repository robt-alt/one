const USER_PROFILE_KEY = "one_user_profile_v1";

export interface UserProfile {
  avatarEmoji: string;
  avatarColor: string;
  avatarUrl: string;
  defaultNickname: string;
  bio: string;
}

export const USER_AVATAR_EMOJIS = [
  "我",
  "👑",
  "😎",
  "🧑‍💻",
  "🚀",
  "🎯",
  "⚡",
  "🐱",
  "🦊",
  "🌟",
] as const;

export const DEFAULT_USER_PROFILE: UserProfile = {
  avatarEmoji: "",
  avatarColor: "#1456f0",
  avatarUrl: "",
  defaultNickname: "",
  bio: "",
};

export function loadUserProfile(): UserProfile {
  try {
    const raw = localStorage.getItem(USER_PROFILE_KEY);
    if (!raw) return { ...DEFAULT_USER_PROFILE };
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return { ...DEFAULT_USER_PROFILE };
    return {
      avatarEmoji: typeof parsed.avatarEmoji === "string" ? parsed.avatarEmoji : "",
      avatarColor:
        typeof parsed.avatarColor === "string" && parsed.avatarColor.trim()
          ? parsed.avatarColor
          : DEFAULT_USER_PROFILE.avatarColor,
      avatarUrl: typeof parsed.avatarUrl === "string" ? parsed.avatarUrl : "",
      defaultNickname: typeof parsed.defaultNickname === "string" ? parsed.defaultNickname : "",
      bio: typeof parsed.bio === "string" ? parsed.bio : "",
    };
  } catch {
    return { ...DEFAULT_USER_PROFILE };
  }
}

export function saveUserProfile(profile: UserProfile): void {
  try {
    localStorage.setItem(USER_PROFILE_KEY, JSON.stringify(profile));
  } catch {
    // ignore storage errors
  }
}
