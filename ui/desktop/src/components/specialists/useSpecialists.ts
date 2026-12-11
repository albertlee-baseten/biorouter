import { useCallback, useEffect, useRef, useState } from 'react';
import type { SpecialistView } from '../../api';
import { isActive } from './copy';
import { fetchSpecialists } from './specialistsApi';

/** How often the page re-reads while a run is in flight. Idle, it reads only on change. */
const ACTIVE_POLL_MS = 1000;

export function useSpecialists() {
  const [specialists, setSpecialists] = useState<SpecialistView[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const mounted = useRef(true);

  const refresh = useCallback(async () => {
    try {
      const next = await fetchSpecialists();
      if (!mounted.current) return;
      setSpecialists(next);
      setLoadError(null);
    } catch (error) {
      if (!mounted.current) return;
      setLoadError(error instanceof Error ? error.message : String(error));
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    void refresh();
    return () => {
      mounted.current = false;
    };
  }, [refresh]);

  const running = (specialists ?? []).some((s) => s.versions.some((v) => isActive(v.status)));
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => void refresh(), ACTIVE_POLL_MS);
    return () => window.clearInterval(timer);
  }, [running, refresh]);

  /** Put a specialist the daemon just returned in place, without waiting for a re-read. */
  const replace = useCallback((view: SpecialistView) => {
    setSpecialists((current) => {
      if (!current) return [view];
      const index = current.findIndex((s) => s.id === view.id);
      if (index === -1) return [...current, view];
      const next = current.slice();
      next[index] = view;
      return next;
    });
  }, []);

  const drop = useCallback((id: string) => {
    setSpecialists((current) => (current ? current.filter((s) => s.id !== id) : current));
  }, []);

  return { specialists, loadError, refresh, replace, drop, running };
}
