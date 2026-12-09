/**
 * BackButton — Steps 间的返回导航
 */
import { ArrowLeft } from 'lucide-react';
import { useTranslation } from 'react-i18next';

interface BackButtonProps<T> {
    disabled?: boolean;
    to: T;
    label?: string;
    onNavigate: (step: T) => void;
    onClearError: () => void;
}

export const BackButton = <T,>({ to, label, onNavigate, onClearError, disabled }: BackButtonProps<T>) => {
    const { t } = useTranslation();
    return (
        <button
            type="button"
            disabled={disabled}
            onClick={() => {
                onNavigate(to);
                onClearError();
            }}
            className="flex items-center gap-1 text-xs text-zinc-400 hover:text-zinc-600 dark:hover:text-zinc-300 transition-colors mb-3"
        >
            <ArrowLeft size={14} /> {label || t('common.back', '返回')}
        </button>
    );
};
