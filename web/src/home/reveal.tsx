import type { ReactNode } from 'react';
import { cn } from '../lib/utils.ts';
import { useInView } from './motion-context.ts';

/** Wraps a chart, table or figure row so its marks animate in on first view (see home.css). */
export function Reveal({ children, className }: { children: ReactNode; className?: string }) {
  const [ref, inView] = useInView<HTMLDivElement>();
  return (
    <div ref={ref} className={cn('mw-reveal', inView && 'mw-in', className)}>
      {children}
    </div>
  );
}
