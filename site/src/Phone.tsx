// An iPhone around a capture of the Remote Relay page (390x742 points). Every size is in `cqw`: it
// scales with the nearest container, which is the carousel's slide.
export default function Phone({ src, className, eager }: { src: string; className: string; eager?: boolean }) {
  return (
    <div className={`${className} h-[50cqw] w-[24cqw] rounded-[3.8cqw] border border-slate-500/70 bg-black p-[0.6cqw] shadow-[0_2cqw_6cqw_rgb(0_0_0/0.7)]`}>
      <div className="relative flex size-full flex-col overflow-hidden rounded-[3.2cqw] bg-[#0c0d0f] text-[1.05cqw]">
        <div className="flex h-[4cqw] shrink-0 items-center justify-between px-[2cqw] font-semibold text-white">
          <span>9:41</span>
          <span className="absolute left-1/2 top-[0.8cqw] h-[1.9cqw] w-[6.8cqw] -translate-x-1/2 rounded-full bg-black" />
          <span className="flex items-center gap-[0.4cqw]">
            <span className="text-[0.85cqw]">5G</span>
            <span className="h-[0.8cqw] w-[1.8cqw] rounded-[0.2cqw] border border-white/60 p-px">
              <span className="block h-full w-3/4 bg-white" />
            </span>
          </span>
        </div>
        <img src={src} alt="" width={780} height={1484} loading={eager ? "eager" : "lazy"} className="min-h-0 w-full flex-1 object-cover object-top" />
        <div className="flex h-[1.4cqw] shrink-0 items-center justify-center">
          <span className="h-[0.35cqw] w-[8cqw] rounded-full bg-white/70" />
        </div>
      </div>
    </div>
  );
}
