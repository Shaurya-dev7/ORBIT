import "./OrbitB2BFooter.css";

export interface OrbitB2BFooterProps {
  siteBaseUrl?: string;
  cloudUrl?: string;
}

const LEGAL_ENTITY_NAME = "ORBIT Systems";

function resolveSiteHref(siteBaseUrl: string, path: string): string {
  const base = siteBaseUrl.replace(/\/+$/, "");
  if (!base) return path;
  return `${base}${path}`;
}

export function OrbitB2BFooter({
  siteBaseUrl = "",
  cloudUrl = "/app/",
}: OrbitB2BFooterProps) {
  const link = (path: string) => resolveSiteHref(siteBaseUrl, path);

  return (
    <footer className="site-footer orbit-b2b-footer">
      <div className="orbit-b2b-footer-container site-footer-inner">
        <div className="footer-grid">
          <div className="footer-brand-col">
            <a className="footer-brand-mark" href={link("/")}>
              ORBIT
            </a>
            <p className="footer-brand-desc">
              Zero-trust userspace Rust execution kernel for autonomous AI agents.
            </p>
          </div>

          <div>
            <div className="footer-col-title">PRODUCT</div>
            <ul className="footer-list">
              <li>
                <a href={link("/")}>Home</a>
              </li>
              <li>
                <a href={link("/blogs/")}>Blogs</a>
              </li>
              <li>
                <a href={link("/pricing/")}>Pricing</a>
              </li>
              <li>
                <a href={link("/contact/")}>Contact</a>
              </li>
              <li>
                <a href={cloudUrl}>Visit Cloud</a>
              </li>
            </ul>
          </div>

          <div>
            <div className="footer-col-title">RESOURCES</div>
            <ul className="footer-list">
              <li>
                <a href={link("/about/")}>About</a>
              </li>
              <li>
                <a href={link("/compliance/")}>Security</a>
              </li>
              <li>
                <a href={link("/status/")}>Status</a>
              </li>
              <li>
                <a href={link("/benchmarks/")}>Benchmarks</a>
              </li>
              <li>
                <a href={link("/docs/")}>Documentation</a>
              </li>
            </ul>
          </div>

          <div>
            <div className="footer-col-title">LEGAL</div>
            <ul className="footer-list">
              <li>
                <a href={link("/terms/")}>Terms of Service</a>
              </li>
              <li>
                <a href={link("/privacy/")}>Privacy Policy</a>
              </li>
              <li>
                <a href={link("/refund-policy/")}>Refund Policy</a>
              </li>
              <li>
                <a href={link("/shipping-policy/")}>Digital Delivery</a>
              </li>
              <li>
                <a href={link("/aup/")}>AUP</a>
              </li>
              <li>
                <a href={link("/dpa/")}>DPA</a>
              </li>
            </ul>
          </div>
        </div>

        <div className="footer-bottom">
          <span>Copyright &copy; 2026 {LEGAL_ENTITY_NAME}. All rights reserved.</span>
        </div>
      </div>
      <div className="site-footer-watermark" aria-hidden="true">
        ORBIT
      </div>
    </footer>
  );
}
