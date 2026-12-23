import type React from 'react';
import { useEffect } from 'react';

export interface CompletionListProps<T> {
  id: string;
  items: T[];
  totalMatches: number;
  truncated: boolean;
  isOpen: boolean;
  highlightedIdx: number;
  onSelect: (item: T) => void;
  onHighlight?: (idx: number) => void;
  getKey: (item: T, index: number) => string;
  renderItem: (
    item: T,
    index: number,
    isHighlighted: boolean,
  ) => React.ReactNode;
  className?: string;
  ariaLabel?: string;
}

export function completionOptionId(listboxId: string, index: number): string {
  return `${listboxId}-option-${index}`;
}

export function CompletionList<T>({
  id,
  items,
  totalMatches,
  truncated,
  isOpen,
  highlightedIdx,
  onSelect,
  onHighlight,
  getKey,
  renderItem,
  className,
  ariaLabel = 'Sugerencias',
}: CompletionListProps<T>) {
  useEffect(() => {
    if (isOpen && highlightedIdx >= 0) {
      document
        .getElementById(completionOptionId(id, highlightedIdx))
        ?.scrollIntoView?.({ block: 'nearest' });
    }
  }, [isOpen, highlightedIdx, id]);

  if (!isOpen || items.length === 0) {
    return null;
  }

  const activeDescendant =
    highlightedIdx >= 0 && highlightedIdx < items.length
      ? completionOptionId(id, highlightedIdx)
      : undefined;

  return (
    <div
      id={id}
      role="listbox"
      aria-label={ariaLabel}
      aria-activedescendant={activeDescendant}
      className={className ? `completion-popover ${className}` : 'completion-popover'}
    >
      {items.map((item, idx) => {
        const isHighlighted = idx === highlightedIdx;
        return (
          <div
            key={getKey(item, idx)}
            id={completionOptionId(id, idx)}
            role="option"
            aria-selected={isHighlighted}
            className={
              isHighlighted
                ? 'completion-option completion-option--active'
                : 'completion-option'
            }
            onMouseEnter={() => onHighlight?.(idx)}
            onMouseDown={(e) => {
              e.preventDefault();
              onSelect(item);
            }}
          >
            {renderItem(item, idx, isHighlighted)}
          </div>
        );
      })}
      {truncated && (
        <div className="completion-footer" role="presentation">
          {`Mostrando ${items.length} de ${totalMatches}`}
        </div>
      )}
    </div>
  );
}
