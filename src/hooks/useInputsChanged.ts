import { useState } from "react";

/** Reset local state during render before a new resource can display the previous one's data. */
export function useInputsChanged(...inputs: unknown[]) {
  const [previous, setPrevious] = useState(inputs);
  const changed = previous.length !== inputs.length ||
    inputs.some((value, i) => !Object.is(value, previous[i]));
  if (changed) setPrevious(inputs);
  return changed;
}
