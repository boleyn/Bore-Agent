import { extendTheme } from "@chakra-ui/react";

export const theme = extendTheme({
  config: {
    initialColorMode: "light",
    useSystemColorMode: false,
  },
  styles: {
    global: {
      "html, body, #__next": {
        height: "100%",
      },
      body: {
        bg: "#ffffff",
        color: "#1d1d1f",
        letterSpacing: "-0.01em",
      },
      "::selection": {
        background: "rgba(0, 122, 255, 0.2)",
      },
    },
  },
  components: {
    Input: {
      baseStyle: {
        field: {
          bg: "#ffffff",
          borderColor: "rgba(0, 0, 0, 0.14)",
          borderRadius: "10px",
          color: "#1d1d1f",
          transitionProperty: "common",
          transitionDuration: "fast",
          _placeholder: {
            fontSize: "sm",
            color: "#707075",
          },
          _hover: {
            borderColor: "rgba(0, 0, 0, 0.26)",
          },
          _focusVisible: {
            borderColor: "#007aff",
            boxShadow: "0 0 0 4px rgba(0,122,255,.12)",
          },
        },
      },
    },
    Textarea: {
      baseStyle: {
        bg: "#ffffff",
        borderColor: "rgba(0, 0, 0, 0.14)",
        borderRadius: "10px",
        color: "#1d1d1f",
        _placeholder: {
          fontSize: "sm",
          color: "#707075",
        },
        _hover: {
          borderColor: "rgba(0, 0, 0, 0.26)",
        },
        _focusVisible: {
          borderColor: "#007aff",
          boxShadow: "0 0 0 4px rgba(0,122,255,.12)",
        },
      },
    },
    Card: {
      baseStyle: {
        container: {
          borderRadius: "16px",
          border: "1px solid rgba(0, 0, 0, 0.08)",
          bg: "#ffffff",
          boxShadow: "0 4px 20px -4px rgba(0, 0, 0, 0.06)",
        },
      },
    },
    Modal: {
      baseStyle: {
        overlay: {
          bg: "rgba(0, 0, 0, 0.18)",
          backdropFilter: "blur(6px)",
        },
        header: {
          // Chakra's zero flex basis can collapse Chinese titles to a single character.
          flex: "0 1 auto",
          minW: 0,
          overflowWrap: "anywhere",
        },
        closeButton: {
          top: 4,
          insetEnd: 4,
          borderRadius: "full",
          color: "#525255",
          bg: "#f0f0f1",
          _hover: { bg: "#e5e5e7" },
        },
        dialog: {
          borderRadius: "24px",
          border: "1px solid rgba(0, 0, 0, 0.06)",
          bg: "#ffffff",
          boxShadow: "var(--dialog-shadow)",
        },
      },
    },
    Menu: {
      baseStyle: {
        list: {
          borderRadius: "16px",
          border: "1px solid rgba(0, 0, 0, 0.08)",
          bg: "#ffffff",
          p: "6px",
          boxShadow: "0 10px 30px -6px rgba(0, 0, 0, 0.12), 0 4px 12px -2px rgba(0, 0, 0, 0.04)",
          minW: "180px",
        },
        item: {
          borderRadius: "10px",
          px: "10px",
          py: "8px",
          fontSize: "15px",
          minH: "38px",
          fontWeight: "400",
          color: "#1d1d1f",
          bg: "transparent",
          _hover: {
            bg: "#f0f0f1",
          },
          _focus: {
            bg: "#f0f0f1",
          },
        },
        divider: {
          borderColor: "rgba(0, 0, 0, 0.06)",
          my: "4px",
        },
      },
    },
    Popover: {
      baseStyle: {
        content: {
          borderRadius: "16px",
          border: "1px solid rgba(0, 0, 0, 0.08)",
          bg: "#ffffff",
          boxShadow: "0 12px 32px -6px rgba(0, 0, 0, 0.12), 0 4px 12px -2px rgba(0, 0, 0, 0.04)",
          _focusVisible: {
            outline: "none",
            boxShadow: "0 12px 32px -6px rgba(0, 0, 0, 0.12), 0 4px 12px -2px rgba(0, 0, 0, 0.04)",
          },
        },
      },
    },
    Tooltip: {
      baseStyle: {
        borderRadius: "8px",
        bg: "#1d1d1f",
        color: "#ffffff",
        fontSize: "12px",
        fontWeight: "500",
        px: "10px",
        py: "5px",
        boxShadow: "0 4px 12px rgba(0, 0, 0, 0.15)",
      },
    },
    IconButton: {
      baseStyle: {
        borderRadius: "10px",
        transitionProperty: "common",
        transitionDuration: "fast",
        _hover: {
          bg: "#f0f0f1",
        },
      },
    },
    Badge: {
      baseStyle: {
        borderRadius: "999px",
        fontWeight: "600",
      },
    },
    Alert: {
      variants: {
        solid: (props: { status?: string }) => {
          const status = props.status;
          if (status === "error") {
            return {
              container: {
                bg: "#dc2626",
                color: "#ffffff",
                borderRadius: "12px",
                boxShadow: "0 10px 25px -5px rgba(0,0,0,0.2)",
              },
            };
          }
          return {
            container: {
              bg: "#1d1d1f",
              color: "#ffffff",
              borderRadius: "12px",
              boxShadow: "0 10px 25px -5px rgba(0,0,0,0.2)",
            },
          };
        },
      },
    },
    Button: {
      baseStyle: {
        borderRadius: "10px",
        fontWeight: "500",
        lineHeight: "1.1",
        minH: "unset",
        transitionProperty: "common",
        transitionDuration: "fast",
      },
      variants: {
        primary: {
          bg: "brand.action",
          fontWeight: "600",
          color: "#ffffff",
          border: "none",
          _hover: {
            bg: "brand.pressed",
            _disabled: { bg: "brand.action" },
          },
          _disabled: { opacity: 0.45 },
        },
        whitePrimary: {
          color: "#1d1d1f",
          border: "1px solid rgba(0, 0, 0, 0.1)",
          bg: "#ffffff",
          _hover: {
            bg: "#f5f5f5",
            borderColor: "rgba(0, 0, 0, 0.18)",
          },
          _active: { bg: "#ececec" },
          _disabled: { opacity: 0.5 },
        },
        ghost: {
          color: "#1d1d1f",
          _hover: {
            bg: "#f0f0f1",
          },
          _active: {
            bg: "#eaeaea",
          },
        },
        outline: {
          borderColor: "rgba(0, 0, 0, 0.12)",
          color: "#1d1d1f",
          bg: "#ffffff",
          _hover: {
            bg: "#f5f5f5",
          },
        },
        danger: {
          bg: "#dc2626",
          color: "#ffffff",
          border: "none",
          _hover: {
            bg: "#b91c1c",
            _disabled: { bg: "#dc2626" },
          },
          _disabled: { opacity: 0.45 },
        },
      },
    },
  },
  colors: {
    brand: { action: "#202022", pressed: "#080808" },
    surface: {
      canvas: "#ffffff",
      rail: "#f5f5f6",
      sidebar: "#fafafa",
      hover: "#f0f0f1",
      active: "#e9e9eb",
      popover: "#ffffff",
      userBubble: "#f4f4f5",
    },
    ink: {
      primary: "#1d1d1f",
      secondary: "#545458",
      muted: "#707075",
    },
    stroke: {
      subtle: "rgba(0, 0, 0, 0.08)",
      light: "rgba(0, 0, 0, 0.06)",
    },
    slate: {
      900: "#0f172a",
    },
    myWhite: {
      100: "#FEFEFE",
      200: "#FDFDFE",
      300: "#FBFBFC",
      400: "#F8FAFB",
      500: "#F6F8F9",
      600: "#F4F6F8",
      700: "#C3C5C6",
      800: "#929495",
      900: "#626263",
      1000: "#313132",
    },
    myGray: {
      "05": "rgba(17, 24, 36, 0.05)",
      1: "rgba(17, 24, 36, 0.1)",
      15: "rgba(17, 24, 36, 0.15)",
      25: "#FBFBFC",
      50: "#F7F8FA",
      100: "#F4F4F7",
      150: "#F0F1F6",
      200: "#E8EBF0",
      250: "#DFE2EA",
      300: "#C4CBD7",
      400: "#8A95A7",
      500: "#667085",
      600: "#485264",
      700: "#383F50",
      800: "#1D2532",
      900: "#111824",
    },
    primary: {
      1: "rgba(100, 218, 122, 0.1)",
      "015": "rgba(100, 218, 122, 0.15)",
      3: "rgba(100, 218, 122, 0.3)",
      5: "rgba(100, 218, 122, 0.5)",
      7: "rgba(100, 218, 122, 0.7)",
      9: "rgba(100, 218, 122, 0.9)",
      50: "#f2fbf4",
      100: "#ddf7e5",
      200: "#baeecd",
      300: "#8ee2a8",
      400: "#64da7a",
      500: "#44c65e",
      600: "#32a549",
      700: "#28823b",
      800: "#236733",
      900: "#1e552c",
    },
    blue: {
      1: "rgba(51, 112, 255, 0.1)",
      "015": "rgba(51, 112, 255, 0.15)",
      3: "rgba(51, 112, 255, 0.3)",
      5: "rgba(51, 112, 255, 0.5)",
      7: "rgba(51, 112, 255, 0.7)",
      9: "rgba(51, 112, 255, 0.9)",
      50: "#F0F4FF",
      100: "#E1EAFF",
      200: "#C5D7FF",
      300: "#94B5FF",
      400: "#5E8FFF",
      500: "#487FFF",
      600: "#3370FF",
      700: "#2B5FD9",
      800: "#2450B5",
      900: "#1D4091",
    },
    red: {
      1: "rgba(217,45,32,0.1)",
      3: "rgba(217,45,32,0.3)",
      5: "rgba(217,45,32,0.5)",
      25: "#FFFBFA",
      50: "#FEF3F2",
      100: "#FEE4E2",
      200: "#FECDCA",
      300: "#FDA29B",
      400: "#F97066",
      500: "#F04438",
      600: "#D92D20",
      700: "#B42318",
      800: "#912018",
      900: "#7A271A",
    },
    green: {
      25: "#F9FEFB",
      50: "#EDFBF3",
      100: "#D1FADF",
      200: "#B9F4D1",
      300: "#76E4AA",
      400: "#32D583",
      500: "#12B76A",
      600: "#039855",
      700: "#027A48",
      800: "#05603A",
      900: "#054F31",
    },
    yellow: {
      25: "#FFFDFA",
      50: "#FFFAEB",
      100: "#FEF0C7",
      200: "#FEDF89",
      300: "#F5C149",
      400: "#FDB022",
      500: "#F79009",
      600: "#DC6803",
      700: "#B54708",
      800: "#93370D",
      900: "#7A2E0E",
    },
    adora: {
      25: "#FCFCFF",
      50: "#F0EEFF",
      100: "#E4E1FC",
      200: "#D3CAFF",
      300: "#B6A8FC",
      400: "#9E8DFB",
      500: "#8774EE",
      600: "#6F5DD7",
      700: "#5E4EBD",
      800: "#4E4198",
      900: "#42387D",
    },
    borderColor: {
      low: "#E8EBF0",
      base: "#DFE2EA",
      high: "#C4CBD7",
      highest: "#8A95A7",
    },
  },
  fonts: {
    heading:
      '-apple-system,BlinkMacSystemFont,"SF Pro Text","PingFang SC","Segoe UI",system-ui,sans-serif',
    body: '-apple-system,BlinkMacSystemFont,"SF Pro Text","PingFang SC","Segoe UI",system-ui,sans-serif',
    mono: '"IBM Plex Mono","JetBrains Mono",ui-monospace,SFMono-Regular,Menlo,Monaco,Consolas,"Liberation Mono","Courier New",monospace',
  },
  fontSizes: {
    mini: "0.75rem",
    xs: "0.8rem",
    sm: "0.875rem",
    md: "1rem",
    lg: "1.25rem",
    xl: "1.5rem",
    "2xl": "1.75rem",
    "3xl": "2rem",
    "4xl": "2.25rem",
    "5xl": "2.8rem",
    "6xl": "3.6rem",
  },
  workspace: {
    skillEditor: {
      header: {
        bg: "linear-gradient(180deg, rgba(255,255,255,0.92) 0%, rgba(248,250,252,0.82) 100%)",
        borderColor: "myGray.200",
      },
      status: {
        idleBg: "green.50",
        idleColor: "green.700",
        dirtyBg: "yellow.50",
        dirtyColor: "yellow.700",
        savingBg: "blue.50",
        savingColor: "blue.700",
        errorBg: "red.50",
        errorColor: "red.700",
      },
      panel: {
        bg: "rgba(255,255,255,0.86)",
        borderColor: "myGray.200",
      },
      sectionTitle: {
        color: "myGray.600",
      },
      inputHint: {
        color: "myGray.500",
      },
      editor: {
        borderColor: "myGray.200",
        bg: "white",
      },
    },
    chatInput: {
      skillMention: {
        bg: "adora.50",
        borderColor: "adora.300",
        color: "adora.800",
        labelColor: "adora.700",
        pickerBorderColor: "adora.200",
        pickerActiveBg: "adora.50",
      },
    },
    header: {
      container: {
        borderColor: "myGray.200",
        bg: "linear-gradient(180deg, rgba(255,255,255,0.9) 0%, rgba(248,250,252,0.75) 100%)",
      },
      divider: {
        bg: "myGray.300",
      },
      viewButton: {
        borderColor: "myGray.200",
        activeBorderColor: "primary.300",
        bg: "rgba(255,255,255,0.92)",
        activeBg: "linear-gradient(135deg, rgba(100,218,122,0.16) 0%, rgba(186,238,205,0.22) 100%)",
        color: "myGray.800",
        activeColor: "primary.700",
        fontSize: "xs",
        fontWeight: "700",
        px: "12px",
        py: "6px",
        radius: "999px",
      },
      error: {
        color: "red.500",
        fontSize: "xs",
      },
    },
    fileExplorer: {
      panel: {
        minW: "220px",
        maxW: "360px",
        w: "272px",
        bg: "white",
        borderColor: "myGray.200",
      },
      spacing: {
        rowY: "6px",
        createRowY: "4px",
        rowRight: 1.5,
        rowRadius: "md",
        treeX: 2,
        treeY: 2,
        searchContainerX: 3,
        searchContainerY: 2,
        headerX: 4,
        headerY: 3,
        searchResultX: 2,
        searchResultY: 1.5,
        searchResultGap: 2,
        searchResultEmptyX: 1,
        searchResultEmptyY: 1,
        menuActionsGap: 1,
      },
      typography: {
        title: "sm",
        row: "sm",
        meta: "xs",
        titleWeight: "600",
        rowWeight: "500",
      },
      colors: {
    brand: { action: "#202022", pressed: "#080808" },
        rowText: "myGray.700",
        rowSelectedBg: "myGray.150",
        rowHoverBg: "myGray.50",
        inputFocusBorder: "blue.400",
        searchResultText: "myGray.700",
        searchResultHoverBg: "myGray.100",
        searchEmptyText: "myGray.500",
      },
      sizes: {
        rowActionIcon: "md",
        menuListW: "180px",
        createMenuListW: "200px",
      },
      motion: {
        chevronTransition: "transform 0.15s ease",
      },
    },
  },
});
