import React, { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { usePopupPosition } from './usePopupPosition';

export interface UserPopupProps {
    anchorEl?: HTMLElement | null;
    anchorRect?: DOMRect | null;
    onSelect: (username: string) => void;
    onClose: () => void;
    onQueryChange?: (query: string) => void;
    onComposingChange?: (isComposing: boolean) => void;
}

export const UserPopup: React.FC<UserPopupProps> = ({
    anchorEl,
    anchorRect,
    onSelect,
    onClose,
    onQueryChange,
    onComposingChange,
}) => {
    const { position, popupPositionRef, isReady } = usePopupPosition(anchorEl, anchorRect);
    const [query, setQuery] = useState('');
    const [activeIndex, setActiveIndex] = useState(0);
    const inputRef = useRef<HTMLInputElement>(null);
    const selectingRef = useRef(false);
    const isComposingRef = useRef(false);
    
    // Read team members from host app (injected via window global)
    const teamMembers: any[] = useMemo(() => {
        return (window as any).__slashTeamMembers || [];
    }, []);

    const filteredMembers = useMemo(() => {
        const keyword = query.trim().toLowerCase();
        if (!keyword) return teamMembers;
        return teamMembers.filter((member: any) => {
            const username = String(member.username || '').toLowerCase();
            const displayName = String(member.display_name || '').toLowerCase();
            return username.includes(keyword) || displayName.includes(keyword);
        });
    }, [query, teamMembers]);

    const handleMemberSelect = (member: any) => {
        if (selectingRef.current) return;
        selectingRef.current = true;
        onSelect(member.username);
    };

    useEffect(() => {
        const focusInput = () => {
            inputRef.current?.focus({ preventScroll: true });
        };
        const rafId = window.requestAnimationFrame(focusInput);
        const timeoutId = window.setTimeout(focusInput, 0);
        return () => {
            window.cancelAnimationFrame(rafId);
            window.clearTimeout(timeoutId);
        };
    }, []);

    useEffect(() => {
        setActiveIndex(0);
    }, [query]);

    useEffect(() => {
        return () => {
            isComposingRef.current = false;
            onComposingChange?.(false);
        };
    }, [onComposingChange]);

    const updateQuery = (nextQuery: string) => {
        setQuery(nextQuery);
        onQueryChange?.(nextQuery);
    };

    const handleConfirmSelection = () => {
        if (filteredMembers.length === 0) return;

        const normalizedQuery = query.trim().toLowerCase();
        const exactMatch = normalizedQuery
            ? filteredMembers.find((member: any) => {
                const username = String(member.username || '').toLowerCase();
                const displayName = String(member.display_name || '').toLowerCase();
                return username === normalizedQuery || displayName === normalizedQuery;
            })
            : null;

        const member = exactMatch ?? filteredMembers[Math.min(activeIndex, filteredMembers.length - 1)];
        if (member) handleMemberSelect(member);
    };

    const handleKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
        if (event.nativeEvent.isComposing || isComposingRef.current) return;

        if (event.key === 'ArrowDown') {
            event.preventDefault();
            event.stopPropagation();
            setActiveIndex((prev) => Math.min(prev + 1, Math.max(filteredMembers.length - 1, 0)));
            return;
        }
        if (event.key === 'ArrowUp') {
            event.preventDefault();
            event.stopPropagation();
            setActiveIndex((prev) => Math.max(prev - 1, 0));
            return;
        }
        if (event.key === 'Enter') {
            event.preventDefault();
            event.stopPropagation();
            handleConfirmSelection();
            return;
        }
        if (event.key === 'Tab') {
            if (filteredMembers.length > 0) {
                event.preventDefault();
                event.stopPropagation();
                handleConfirmSelection();
            }
            return;
        }
        if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            onClose();
        }
    };

    useEffect(() => {
        const handleDocumentKeyDown = (event: KeyboardEvent) => {
            if (event.isComposing || isComposingRef.current) return;
            if (!['ArrowDown', 'ArrowUp', 'Enter', 'Tab', 'Escape'].includes(event.key)) return;

            const target = event.target as HTMLElement | null;
            const isInsidePopup = Boolean(target?.closest?.('.task-user-input-popup'));
            const activeElement = document.activeElement as HTMLElement | null;
            const activeIsPopupInput = activeElement === inputRef.current;
            if (isInsidePopup || activeIsPopupInput) return;

            const activeIsOtherEditable = Boolean(
                activeElement
                && activeElement !== document.body
                && activeElement !== inputRef.current
                && !activeElement.closest?.('.task-user-input-popup')
                && (
                    activeElement.tagName === 'INPUT'
                    || activeElement.tagName === 'TEXTAREA'
                )
            );

            if (activeIsOtherEditable) return;

            event.preventDefault();
            event.stopImmediatePropagation();

            if (event.key === 'ArrowDown') {
                setActiveIndex((prev) => Math.min(prev + 1, Math.max(filteredMembers.length - 1, 0)));
                return;
            }
            if (event.key === 'ArrowUp') {
                setActiveIndex((prev) => Math.max(prev - 1, 0));
                return;
            }
            if (event.key === 'Enter' || event.key === 'Tab') {
                if (filteredMembers.length > 0) handleConfirmSelection();
                return;
            }
            if (event.key === 'Escape') {
                onClose();
            }
        };

        document.addEventListener('keydown', handleDocumentKeyDown, true);
        return () => document.removeEventListener('keydown', handleDocumentKeyDown, true);
    }, [activeIndex, filteredMembers, query, onClose]);

    if (!anchorEl && !anchorRect) return null;

    const stopEditorPointerCapture = (event: React.SyntheticEvent) => {
        event.stopPropagation();
    };

    const selectFromPointer = (event: React.SyntheticEvent, member: any) => {
        event.preventDefault();
        event.stopPropagation();
        handleMemberSelect(member);
    };

    return createPortal(
        <div
            ref={popupPositionRef}
            className="task-user-input-popup"
            style={{
                position: 'fixed',
                left: position.x,
                top: position.y,
                zIndex: 1000,
                opacity: isReady ? 1 : 0,
                pointerEvents: isReady ? 'auto' : 'none'
            }}
            onPointerDown={stopEditorPointerCapture}
            onMouseDown={stopEditorPointerCapture}
            onClick={stopEditorPointerCapture}
        >
            <div className="task-metadata-backdrop" onClick={onClose} />
            <input
                ref={inputRef}
                className="task-user-input"
                value={query}
                onChange={(event) => updateQuery(event.target.value)}
                onKeyDown={handleKeyDown}
                placeholder="Search member or press Enter"
                onPointerDown={stopEditorPointerCapture}
                onMouseDown={stopEditorPointerCapture}
                onClick={stopEditorPointerCapture}
                onCompositionStart={() => {
                    isComposingRef.current = true;
                    onComposingChange?.(true);
                }}
                onCompositionEnd={(event) => {
                    isComposingRef.current = false;
                    onComposingChange?.(false);
                    updateQuery(event.currentTarget.value);
                }}
            />
            {filteredMembers.length > 0 ? (
                <div className="task-member-list">
                    {filteredMembers.map((member: any, index: number) => (
                        <button
                            type="button"
                            key={member.username}
                            className={`task-member-option${index === activeIndex ? ' is-active' : ''}`}
                            onPointerDown={(event) => selectFromPointer(event, member)}
                            onMouseDown={(event) => selectFromPointer(event, member)}
                            onClick={(event) => selectFromPointer(event, member)}
                            onMouseEnter={() => setActiveIndex(index)}
                        >
                            <span className="task-member-avatar">
                                {(member.display_name || member.username).charAt(0).toUpperCase()}
                            </span>
                            <span className="task-member-info">
                                <span className="task-member-name">
                                    {member.display_name || member.username}
                                </span>
                                <span className="task-member-username">
                                    @{member.username}
                                </span>
                            </span>
                        </button>
                    ))}
                </div>
            ) : (
                <div className="task-member-empty">No matching members</div>
            )}
        </div>,
        document.body
    );
};
