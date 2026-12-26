import { useCallback, useState } from "react";

/** Runs an action that may fail, holding its busy state and the problem to show. */
export function useAction() {
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string>();
  const run = useCallback(
    async (
      action: () => Promise<void>,
      describe: (error: unknown) => string,
    ) => {
      setBusy(true);
      setProblem(undefined);
      try {
        await action();
      } catch (error) {
        setProblem(describe(error));
      } finally {
        setBusy(false);
      }
    },
    [],
  );
  return { busy, problem, run, clear: () => setProblem(undefined) };
}
