import React from 'react';

interface BadgeProps {
  children: React.ReactNode;
  variant?: 'watching' | 'completed' | 'pending' | 'dropped' | 'default' | 'accent';
  className?: string;
}

export const Badge: React.FC<BadgeProps> = ({
  children,
  variant = 'default',
  className = ''
}) => {
  const baseStyle = "inline-flex items-center px-2 py-0.5 rounded-md text-[10px] font-bold uppercase tracking-wider select-none border";

  const variants = {
    watching: "bg-sky-950/90 text-sky-300 border-sky-400/40",
    completed: "bg-emerald-950/90 text-emerald-300 border-emerald-400/40",
    pending: "bg-amber-950/90 text-amber-300 border-amber-400/40",
    dropped: "bg-rose-950/90 text-rose-300 border-rose-400/40",
    default: "bg-slate-900/90 text-slate-200 border-slate-600/50",
    accent: "bg-violet-950/90 text-violet-300 border-violet-400/40"
  };

  return (
    <span className={`${baseStyle} ${variants[variant]} ${className}`}>
      {children}
    </span>
  );
};
