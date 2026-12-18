/** @type {import('tailwindcss').Config} */
export default {
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        obsidian: "#0B0D12",
        panel: "#151922",
        skyaccent: "#38BDF8",
        violetaccent: "#8B5CF6",
      },
    },
  },
  plugins: [],
};
