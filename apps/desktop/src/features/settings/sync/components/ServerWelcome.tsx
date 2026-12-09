import { Cloud } from 'lucide-react';

export function ServerWelcome({ title, description }: { title: string; description: string }) {
    return (
        <div className="glass-panel flex flex-col items-center justify-center py-10 px-6 text-center rounded-2xl mb-6 shadow-sm">
            <div className="relative mb-6 flex items-center justify-center group cursor-default">
                <div
                    className="absolute w-44 h-44 opacity-80 group-hover:opacity-100 group-hover:scale-110 transition-all duration-700 pointer-events-none mix-blend-multiply dark:mix-blend-lighten"
                    style={{
                        background:
                            'radial-gradient(circle, rgba(0,47,167,0.18) 0%, rgba(0,47,167,0) 65%)',
                    }}
                />
                <div className="relative w-20 h-20 rounded-3xl bg-linear-to-br from-white to-[#002FA7]/5 dark:from-zinc-800 dark:to-[#002FA7]/20 shadow-xl dark:shadow-md border border-white dark:border-blue-500/30 flex items-center justify-center transform transition-all duration-500 group-hover:-translate-y-1.5 ring-4 ring-[#002FA7]/10 dark:ring-blue-400/20 backdrop-blur-md">
                    <Cloud
                        className="text-[#002FA7] dark:text-blue-400 transition-transform duration-500 group-hover:scale-110"
                        size={34}
                        strokeWidth={1.5}
                    />
                </div>
            </div>
            <h3 className="text-[18px] font-extrabold text-zinc-900 dark:text-white mb-2.5 tracking-tight">
                {title}
            </h3>
            <p className="text-[13px] font-medium text-[#545454] dark:text-[#C8C8C8] px-4 leading-relaxed max-w-[340px]">
                {description}
            </p>
        </div>
    );
}
