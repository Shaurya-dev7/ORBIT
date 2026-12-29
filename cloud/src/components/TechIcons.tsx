export type TechIconName =
  | "python"
  | "typescript"
  | "rust"
  | "mcp"
  | "openai"
  | "anthropic"
  | "langgraph"
  | "terminal";

export function TechIcon({
  name,
  size = 20,
}: {
  name: TechIconName;
  size?: number;
}) {
  switch (name) {
    case "python":
      return (
        <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <path
            d="M11.9 2C7.4 2 7.7 3.95 7.7 3.95l.01 2.02h4.27v.61H6.01S3 6.24 3 10.62s2.63 4.22 2.63 4.22h1.57v-2.03s-.08-2.63 2.59-2.63h4.45s2.5-.04 2.5-2.42V4.52S17.12 2 11.9 2Zm-2.45 1.46a.8.8 0 1 1 0 1.6.8.8 0 0 1 0-1.6Z"
            fill="#3776AB"
          />
          <path
            d="M12.1 22c4.5 0 4.2-1.95 4.2-1.95l-.01-2.02h-4.27v-.61h5.97S21 17.76 21 13.38s-2.63-4.22-2.63-4.22h-1.57v2.03s.08 2.63-2.59 2.63H9.76s-2.5.04-2.5 2.42v3.24S6.88 22 12.1 22Zm2.45-1.46a.8.8 0 1 1 0-1.6.8.8 0 0 1 0 1.6Z"
            fill="#E0AE2A"
          />
        </svg>
      );
    case "typescript":
      return (
        <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <rect x="2" y="2" width="20" height="20" rx="4" fill="#3178C6" />
          <path
            d="M11.65 11.35H9.35V18H7.55v-6.65H5.25V9.8h6.4v1.55Zm1.15 4.82c.56.33 1.25.52 1.98.52.86 0 1.36-.34 1.36-.88 0-.47-.32-.75-1.26-1.08-1.35-.47-2.2-1.17-2.2-2.34 0-1.34 1.12-2.33 2.94-2.33.86 0 1.54.18 2.02.42l-.42 1.44c-.35-.18-.94-.39-1.62-.39-.8 0-1.18.36-1.18.74 0 .45.36.68 1.36 1.06 1.46.53 2.1 1.26 2.1 2.42 0 1.36-1.06 2.41-3.16 2.41-.95 0-1.82-.24-2.32-.54l.4-1.45Z"
            fill="#FFFFFF"
          />
        </svg>
      );
    case "rust":
      return (
        <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="12" cy="12" r="6.8" />
          <path d="M12 2.4v2.1M12 19.5v2.1M2.4 12h2.1M19.5 12h2.1M5.2 5.2l1.5 1.5M17.3 17.3l1.5 1.5M18.8 5.2l-1.5 1.5M6.7 17.3l-1.5 1.5" />
          <path d="M9.6 15.2V8.9h3.1a1.75 1.75 0 0 1 0 3.5H9.6m2.8 0 2.1 2.8" />
        </svg>
      );
    case "mcp":
      return (
        <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3.5 12h4.2" />
          <path d="M16.3 12h4.2" />
          <rect x="7.7" y="7.5" width="3.8" height="9" rx="1.2" />
          <rect x="12.5" y="7.5" width="3.8" height="9" rx="1.2" />
          <circle cx="12" cy="4.2" r="1.35" fill="currentColor" stroke="none" />
          <circle cx="12" cy="19.8" r="1.35" fill="currentColor" stroke="none" />
          <path d="M12 5.6v1.9M12 16.5v1.9" />
        </svg>
      );
    case "openai":
      return (
        <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.55" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M12 3.2a4.3 4.3 0 0 1 4.1 3l2.6 1.5a4.3 4.3 0 0 1 .4 7.3v.1a4.3 4.3 0 0 1-4.1 5.7 4.3 4.3 0 0 1-3-.9 4.3 4.3 0 0 1-7-2.6 4.3 4.3 0 0 1-1.3-5.9 4.3 4.3 0 0 1 3.5-6.6A4.3 4.3 0 0 1 12 3.2Z" />
          <path d="M9.6 10.6 12 9.2l2.4 1.4v2.8L12 14.8l-2.4-1.4v-2.8Z" />
          <path d="M12 9.2V4.7M14.4 10.6l3.9-2.2M14.4 13.4l3.9 2.2M12 14.8v4.5M9.6 13.4l-3.9 2.2M9.6 10.6 5.7 8.4" />
        </svg>
      );
    case "anthropic":
      return (
        <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <path d="M14.1 5h2.55l4.9 14h-2.55l-4.9-14Z" fill="currentColor" />
          <path d="M7.35 5h2.55l4.9 14h-2.55l-1.05-3.15H6.05L5 19H2.45l4.9-14Zm-.6 8.55h3.75L8.63 8 6.75 13.55Z" fill="currentColor" />
        </svg>
      );
    case "langgraph":
      return (
        <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="5.5" cy="6.5" r="2.3" />
          <circle cx="18.5" cy="6.5" r="2.3" />
          <circle cx="12" cy="17.8" r="2.3" />
          <path d="M7.8 6.5h7.6" />
          <path d="m14.1 4.9 1.7 1.6-1.7 1.6" />
          <path d="M6.7 8.5 10.8 15.8" />
          <path d="M17.3 8.5 13.2 15.8" />
        </svg>
      );
    case "terminal":
    default:
      return (
        <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <rect x="2.8" y="4.2" width="18.4" height="15.6" rx="3" />
          <polyline points="6.8 9.2 9.8 12 6.8 14.8" />
          <line x1="12.2" y1="14.8" x2="17" y2="14.8" />
        </svg>
      );
  }
}
