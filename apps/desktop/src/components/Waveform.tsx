interface WaveformProps {
  bands: number[];
  active: boolean;
  speechActive: boolean;
  compact?: boolean;
}

export function Waveform({ bands, active, speechActive, compact = false }: WaveformProps) {
  const safeBands = bands.length === 8 ? bands : [0.08, 0.1, 0.12, 0.14, 0.14, 0.12, 0.1, 0.08];
  const maxHeight = compact ? 26 : 44;
  const barWidth = compact ? "w-1" : "w-1.5";

  return (
    <div
      className="flex items-center gap-1"
      style={{ height: `${maxHeight}px` }}
      aria-label="Live microphone audio spectrum"
      role="img"
    >
      {safeBands.map((raw, idx) => {
        const clamped = active ? Math.min(1, Math.max(0.12, raw)) : 0.14;
        const px = Math.round(clamped * maxHeight);
        const tone = !active
          ? "bg-slate-600/50"
          : speechActive
            ? "bg-emerald-400"
            : "bg-slate-400/80";

        return (
          <span
            key={idx}
            className={`${barWidth} rounded-full transition-[height,background-color] duration-75 ${tone}`}
            style={{ height: `${px}px` }}
          />
        );
      })}
    </div>
  );
}
