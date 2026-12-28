import Phone from "./Phone";

// A phone showing the Remote Relay page, beside a capture of the desktop it drives. Both show the
// same session: the phone is the real page (src/web) with the one in apps/desktop/tests/demo/remote.rs.
// Every size is in `cqw`, so it scales as one picture with the slide.
export default function RemoteSlide({ alt, hidden, className }: { alt: string; hidden: boolean; className: string }) {
  return (
    <div role="img" aria-label={alt} aria-hidden={hidden} className={`${className} overflow-hidden bg-[radial-gradient(120%_100%_at_75%_50%,#064e3b_0%,#020617_62%)] [container-type:inline-size]`}>
      <div aria-hidden="true">
        <img src="/app-remote.webp" alt="" width={2400} height={1520} loading="lazy" className="absolute left-[4.5cqw] top-[7.7cqw] w-[62cqw] rounded-[0.8cqw] border border-white/15 shadow-2xl" />

        <Phone src="/app-remote-phone.webp" className="absolute right-[4.5cqw] top-[2.4cqw]" />
      </div>
    </div>
  );
}
