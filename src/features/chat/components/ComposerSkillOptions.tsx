import { Box, Flex, HStack, MenuItem, Text } from "@chakra-ui/react";
import { Check } from "lucide-react";
import { ChatGptSkillsNavIcon } from "@components/customize/CustomizeIcons";

type Props = {
  availableSkillOptions: { name: string; description?: string }[];
  selectedSkillList: string[];
  toggleSkill: (name: string, checked: boolean) => void;
};

export default function ComposerSkillOptions({ availableSkillOptions, selectedSkillList, toggleSkill }: Props) {
  return availableSkillOptions.map((skill) => {
    const checked = selectedSkillList.includes(skill.name);
    return (
      <MenuItem
        key={skill.name}
        borderRadius="10px"
        px={2.5}
        py={2}
        bg={checked ? "rgba(2, 133, 255, 0.06)" : "transparent"}
        _hover={{ bg: checked ? "rgba(2, 133, 255, 0.1)" : "#F4F4F5" }}
        onClick={() => toggleSkill(skill.name, checked)}
      >
        <HStack justify="space-between" w="full" spacing={2.5}>
          <Flex align="center" gap={2} minW={0}>
            <Box color={checked ? "#0285FF" : "#6B7280"} flexShrink={0}>
              <ChatGptSkillsNavIcon size={14} />
            </Box>
            <Box minW={0}>
              <Text fontSize="13px" fontWeight={checked ? "600" : "500"} color="#111827" noOfLines={1}>
                {skill.name}
              </Text>
              {skill.description && (
                <Text fontSize="11px" color="#6B7280" noOfLines={1}>
                  {skill.description}
                </Text>
              )}
            </Box>
          </Flex>
          {checked ? (
            <Box color="#0285FF" flexShrink={0}>
              <Check size={14} />
            </Box>
          ) : null}
        </HStack>
      </MenuItem>
    );
  });
}
